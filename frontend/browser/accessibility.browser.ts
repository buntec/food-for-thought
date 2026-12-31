import { AxeBuilder } from '@axe-core/playwright'
import { expect, test, type Page } from '@playwright/test'
import { longTitle, serve, tailscale } from './fixture'
import { pluginLists, score } from './pluginLists'
import { replacement } from './pluginReviews'
import { endpoint, hn, valuePage } from './values'
import { closeFeeds, isPhone, openFeedPlugins, openFeeds, openInstaller, openPluginSettings, settle, title } from './layout'

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })

async function choose(page: Page) {
  await page.getByLabel('Website or feed address').fill('example.org')
  await page.keyboard.press('Enter')
  await expect(page.getByRole('radio').first()).toBeChecked()
}

async function editFolder(page: Page) {
  await openFeeds(page)
  await button(page, 'Actions for folder Science').click()
  await page.getByRole('menuitem', { name: 'Edit…' }).click()
  await expect(page.getByRole('dialog').getByRole('textbox', { name: 'Name' })).toBeFocused()
}

async function transfer(page: Page) {
  await openFeeds(page)
  await button(page, 'More actions').click()
  await page.getByRole('menuitem', { name: 'Import and export…' }).click()
  await expect(page.getByRole('dialog', { name: 'Import and export' })).toBeVisible()
}

/** Fills in the form for a page without a feed. */
async function follow(page: Page) {
  await button(page, 'Follow a page without a feed').click()
  const dialog = page.getByRole('dialog', { name: 'Follow a page' })
  await expect(dialog.getByLabel('Page address')).toBeFocused()
  await dialog.getByLabel('Page address').fill('example.org')
  for (const name of ['Item', 'Title', 'Date', 'Content']) await dialog.getByLabel(name + ' selector').fill('article')
}

const screens: Record<string, { hash?: string, library?: Parameters<typeof serve>[1], ignored?: string, open?: (page: Page) => Promise<void> }> = {
  'the list': {},
  'choosing article columns': { hash: 'feed-1/all', library: { fields: true }, async open(page) {
    await button(page, 'Columns').click()
    await page.getByRole('checkbox', { name: 'Points', exact: true }).check()
  } },
  'sorting and filtering a feed': { hash: 'feed-1/unread', library: { fields: true }, async open(page) {
    await button(page, 'Sort and filter').click()
    await page.getByRole('textbox', { name: 'Value' }).fill('100')
    await button(page, 'Add filter').click()
    await expect(button(page, 'Remove Points at least 100')).toBeVisible()
    await button(page, 'Sort and filter').click()
    await expect(page.getByRole('dialog', { name: 'Sort and filter' })).toBeVisible()
  } },
  'active field filters': { hash: 'feed-1/unread', library: { fields: true }, async open(page) {
    await button(page, 'Sort and filter').click()
    await page.getByRole('textbox', { name: 'Value' }).fill('0')
    await button(page, 'Add filter').click()
    await expect(button(page, 'Remove Points at least 0')).toBeVisible()
  } },
  'article columns': { hash: 'feed-1/all', library: { fields: true }, async open(page) {
    if (page.viewportSize()!.width >= 1024) await page.setViewportSize({ width: 1680, height: 900 })
    await button(page, 'Columns').click()
    for (const name of ['Points', 'Comments']) await page.getByRole('checkbox', { name, exact: true }).check()
    await page.keyboard.press('Escape')
    await expect(page.getByRole('link', { name: /Points 0.*Comments 27/ })).toBeVisible()
  } },
  'compact article metadata': { hash: 'feed-1/all/best/Story', library: { fields: true }, async open(page) {
    await button(page, 'Columns').click()
    for (const box of await page.getByRole('checkbox').all()) await box.check()
    await page.keyboard.press('Escape')
    await expect(page.getByRole('link', { name: /Verified No/ })).toBeVisible()
  } },
  'feed plugins': { async open(page) {
    await pluginLists(page, [{ ...score, config: { ...score.config, ['long'.repeat(40)]: 'boolean?' } }, { ...score, name: 'tags', description: 'Long'.repeat(80) }],
      [{ name: 'score', config: { tag: 'news', scale: 0, enabled: false } }, { name: 'broken' }], [{ name: 'first' }])
    await openFeedPlugins(page)
    await page.getByLabel('tag', { exact: true }).fill('local')
    await expect(button(page, 'Save')).toBeVisible()
  } },
  'managing plugins': { async open(page) {
    await pluginLists(page, [{ ...replacement().installed, origin: { url: 'https://test.example/' + 'long'.repeat(80) },
      description: longTitle, problems: ['feed 1, last refresh: score.lua:1: error\nstack traceback:\n\t' + 'x'.repeat(500)] }])
    await openPluginSettings(page)
    await expect(button(page, 'Check for update')).toBeVisible()
  } },
  'removing a plugin': { async open(page) {
    await pluginLists(page, [{ ...score, name: 'x'.repeat(64) }])
    await openPluginSettings(page)
    await button(page, 'Remove…').click()
    await expect(page.getByRole('alertdialog')).toBeVisible()
  } },
  'plugins for every feed': { async open(page) {
    await pluginLists(page, [score], [], [{ name: 'score', config: { tag: 'news' } }])
    await openPluginSettings(page)
    await button(page, 'Plugins for every feed…').click()
    await page.getByLabel('tag', { exact: true }).fill('local')
    await expect(button(page, 'Save')).toBeVisible()
  } },
  'previewing article values': { async open(page) {
    await pluginLists(page, [hn], [{ name: 'hn' }])
    const preview = valuePage(true, ['updated', 'updated', 'no_values', 'drop_ignored', 'plugin_error'])
    preview.entries[1].title = longTitle.repeat(5)
    await page.route(endpoint, route => route.fulfill({ json: preview }))
    await openFeedPlugins(page)
    await button(page, 'Preview values…').click()
    await expect(button(page, 'Fill in values')).toBeVisible()
  } },
  'retrying a preview of article values': { async open(page) {
    await pluginLists(page, [hn], [{ name: 'hn' }])
    await page.route(endpoint, route => route.fulfill({ status: 409, json: { code: 'busy' } }))
    await openFeedPlugins(page)
    await button(page, 'Preview values…').click()
    await expect(button(page, 'Try again')).toBeEnabled()
  } },
  'finished filling in values': { async open(page) {
    await pluginLists(page, [hn], [{ name: 'hn' }])
    await page.route(endpoint, route => route.fulfill({
      json: valuePage(!route.request().postDataJSON().apply, ['updated', 'unchanged', 'no_values', 'drop_ignored', 'plugin_error']),
    }))
    await openFeedPlugins(page)
    await button(page, 'Preview values…').click()
    await button(page, 'Fill in values').click()
    await expect(button(page, 'Choose columns…')).toBeVisible()
  } },
  'choosing a plugin': { open: openInstaller },
  'reviewing a plugin update': { async open(page) {
    const review = replacement()
    review.candidate.source += '-- ' + 'x'.repeat(500)
    review.candidate.origin = { url: 'https://example.org/' + 'long'.repeat(40) }
    await page.route('**/api/plugins/inspect', route => route.fulfill({ json: review }))
    await openInstaller(page)
    await page.getByLabel('Plugin address').fill('https://example.org/file')
    await button(page, 'Review').click()
    await button(page, 'Source code').click()
  } },
  'installed plugin': { async open(page) {
    const review = replacement()
    await page.route('**/api/plugins/inspect', route => route.fulfill({ json: review }))
    await page.route('**/api/plugins/install', route => route.fulfill({ status: 204 }))
    await openInstaller(page)
    await page.getByLabel('Plugin address').fill('https://example.org/file')
    await button(page, 'Review').click()
    await page.getByRole('checkbox', { name: /Replace the existing/ }).check()
    await button(page, 'Update').click()
    await expect(button(page, 'Done')).toBeVisible()
  } },
  'entry retention': { async open(page) {
    await page.route('**/api/retention', route => route.fulfill({ json: {
      current: 'days:90', default_policy: 'days:90', count: 0, examples: [], token: '', saved: false,
    } }))
    await openFeeds(page)
    await button(page, 'Settings').click()
    await expect(page.getByLabel('Days', { exact: true })).toBeVisible()
  } },
  ...Object.fromEntries(Object.entries(tailscale).flatMap(([state, access]) => ['Settings', 'Open on phone'].map(name =>
    [`${name} with Tailscale access ${state}`, { library: { access }, async open(page: Page) {
      await openFeeds(page)
      await button(page, name).click()
      await expect(page.getByRole('dialog', { name }).getByRole('status', { name: 'Tailscale status' })).not.toContainText('Loading')
      await expect(page.getByRole('dialog', { name }).getByText('Loading…')).toHaveCount(0)
    } }]))),
  'managing tags': { async open(page) {
    await page.route('**/api/tags', route => route.fulfill({ json: [{ id: 1, name: 'Local', count: 2 }] }))
    await page.reload()
    await openFeeds(page)
    await button(page, 'Manage tags').click()
    await expect(page.getByRole('dialog', { name: 'Manage tags' })).toBeVisible()
  } },
  'editing tags': { async open(page) {
    await button(page, 'Tags').click()
    await expect(page.getByRole('dialog')).toBeVisible()
  } },
  'a change that couldn’t be saved': { async open(page) {
    await page.route('**/entries/mark-read', route => route.fulfill({ status: 503 }))
    await button(page, 'Mark all read').click()
    await expect(button(page, 'Dismiss')).toBeVisible()
  } },
  // The buttons fade in once the results have loaded.
  'search results': { hash: 'library/all/best/Story', open: page => expect(button(page, 'Tags')).toBeEnabled() },
  'search results of a folder by date': { hash: 'folder-1/all/date/Story', async open(page) {
    await expect(button(page, 'Sort by relevance')).toBeVisible()
    await expect(button(page, 'Tags')).toBeEnabled()
  } },
  'an article': { hash: 'library/unread/119', open: page => expect(page.getByText('The end')).toBeAttached() },
  'a missing article': { hash: 'library/unread/999', async open(page) {
    await page.route('**/entries/999', route => route.fulfill({ status: 404 }))
    await page.reload()
    await expect(page.getByRole('alert').filter({ hasText: 'no longer exists' })).toBeVisible()
  } },
  'an empty list': { hash: 'feed-5/unread', open: page => expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible() },
  'feeds with problems': { hash: 'problems', open: page => expect(page.getByRole('button', { name: 'Retry' })).toHaveCount(2) },
  'the first run': { library: { feeds: 0 } },
  'sign-in': { library: { isSignedIn: false } },
  'the feeds with a password': { library: { hasPassword: true }, open: openFeeds },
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
  'a folder menu': { async open(page) {
    await openFeeds(page)
    await button(page, 'Actions for folder Science').click()
    await expect(page.getByRole('menuitem', { name: 'Delete…' })).toBeInViewport({ ratio: 1 })
  } },
  'editing a folder': { open: editFolder },
  // The focused search field scrolls its options with the arrow keys, which axe can't tell.
  'choosing the feeds of a folder': { ignored: 'scrollable-region-focusable', async open(page) {
    await editFolder(page)
    await page.getByRole('dialog').getByRole('button', { name: /^Feeds/ }).click()
    await expect(page.getByRole('option', { name: 'Feed 1', exact: true })).toBeVisible()
  } },
  'deleting a folder': { async open(page) {
    await openFeeds(page)
    await button(page, 'Actions for folder Science').click()
    await page.getByRole('menuitem', { name: 'Delete…' }).click()
    await expect(page.getByRole('alertdialog')).toBeVisible()
  } },
  'import and export': { open: transfer },
  'an import report': { async open(page) {
    await transfer(page)
    await page.locator('input[type=file]').setInputFiles({ name: 'feeds.opml', mimeType: '', buffer: Buffer.from('<opml/>') })
    await button(page, 'Import').click()
    await page.getByRole('button', { name: 'Added (12)' }).click()
    await page.getByRole('button', { name: 'Skipped (1)' }).click()
  } },
  'a choice of feeds': { async open(page) {
    await openFeeds(page)
    await button(page, 'Add feed').click()
    await choose(page)
  } },
  'a choice of feeds on the first run': { library: { feeds: 0 }, open: choose },
  'following a page': { library: { feeds: 0 }, open: follow },
  'a preview of a page': { async open(page) {
    await openFeeds(page)
    await button(page, 'Add feed').click()
    await follow(page)
    await page.keyboard.press('Enter')
    await expect(page.getByRole('region', { name: 'Preview' })).toBeFocused()
  } },
  'a selector that doesn’t work': { library: { feeds: 0 }, async open(page) {
    await page.route('**/api/feeds/preview', route => route.fulfill({ status: 422, json: {
      code: 'bad_selector', problem: 'other', retry_after_seconds: null, selector: 'title',
      message: `title selector "${'a-long-class-name'.repeat(20)}": invalid CSS selector`,
    } }))
    await follow(page)
    await page.keyboard.press('Enter')
    await expect(page.getByLabel('Title selector')).toHaveAttribute('aria-invalid', 'true')
  } },
  'a folder': { hash: 'folder-2/unread', open: page => expect(button(page, 'Refresh')).toBeEnabled() },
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

/** What needs sideways scrolling or is cut off. Code and tables may scroll, and text may end in an ellipsis. */
const overflow = (page: Page) => page.evaluate(() => [...document.querySelectorAll<HTMLElement>('*')].filter(node => {
  const { overflowX, textOverflow, webkitLineClamp } = getComputedStyle(node)
  if (!node.checkVisibility({ visibilityProperty: true }) || node.closest('[data-scrolls]')) return false
  // Text only for screen readers is a pixel wide.
  if (node.clientWidth <= 1 || textOverflow === 'ellipsis' || webkitLineClamp !== 'none') return false
  return node.scrollWidth > node.clientWidth + 1 && (overflowX !== 'visible' || node.matches('html, button'))
}).map(node => `${node.scrollWidth} in ${node.clientWidth}: ${node.outerHTML.slice(0, 200)}`))

for (const [name, { hash = 'library/unread', library, ignored, open }] of Object.entries(screens)) {
  test(name + ' is accessible in both color schemes', async ({ page }) => {
    await serve(page, library)
    await page.goto('/#' + hash)
    // A heading shows before the feeds have loaded, which can replace it and enable buttons.
    await page.waitForLoadState('networkidle')
    // A phone has one pane, so a missing article's message is its main heading.
    await expect(title(page).first()).toBeVisible()
    await open?.(page)
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme })
      await settle(page)
      const { violations } = await new AxeBuilder({ page })
        .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa', 'best-practice'])
        // Takes links to lists for links within the page.
        .disableRules(['skip-link', ...ignored ? [ignored] : []])
        .analyze()
      expect(violations.map(({ id, nodes }) => [id, nodes.map(node => node.failureSummary + '\n' + node.html)]), colorScheme).toEqual([])
    }
    expect(await overflow(page)).toEqual([])
    expect(await title(page).count()).toBe(1)
  })

  test(name + ' fits at 400 percent zoom', async ({ page }) => {
    // 1280 by 1024 pixels at 400 percent.
    await page.setViewportSize({ width: 320, height: 256 })
    await serve(page, library)
    await page.goto('/#' + hash)
    // A heading shows before the feeds have loaded, which can replace it and enable buttons.
    await page.waitForLoadState('networkidle')
    await expect(title(page).first()).toBeVisible()
    await open?.(page)
    await settle(page)
    expect(await overflow(page)).toEqual([])
    // The heading's row fits, and the buttons beside it leave it some space.
    const { width } = page.viewportSize()!
    expect(await title(page).first().evaluate(node => node.getBoundingClientRect().width)).toBeGreaterThanOrEqual(20)
    for (const control of await page.getByRole('main').getByRole('button').all()) {
      const box = await control.boundingBox()
      if (box && await control.isVisible()) expect(box.x + box.width, await control.innerText()).toBeLessThanOrEqual(width)
    }
  })
}

test('buttons with only an icon have tooltips, with their shortcuts', async ({ page }) => {
  test.slow()
  const found: Record<string, string> = {}
  async function point(name: string, control = button(page, name)) {
    // A click hides the tooltip until the pointer returns.
    await page.mouse.move(0, 0)
    await control.hover()
    const tooltip = page.getByRole('tooltip').filter({ visible: true, hasText: name })
    await expect(tooltip, name || await control.innerHTML()).toHaveCount(1)
    return (await tooltip.innerText()).trim()
  }
  /** Points at each one not seen before, in the open dialog if there is one. */
  async function collect() {
    await settle(page)
    const scope = await page.locator('dialog[open]').count() ? page.locator('dialog[open]') : page.locator('body')
    for (const control of await scope.locator(':is(button, a):visible:has(svg):not([inert] *)').all()) {
      // Text for screen readers only is a pixel wide.
      const hasText = await control.evaluate(node => [...node.querySelectorAll('*')].some(item =>
        item.clientWidth !== 1 && [...item.childNodes].some(child => child.nodeType === 3 && child.textContent!.trim())))
      const name = await control.getAttribute('aria-label') ?? ''
      if (!hasText && !(name in found) && await control.isEnabled()) found[name] = await point(name, control)
    }
  }

  await serve(page, { feeds: 5 })
  await page.goto('/#library/unread/119')
  await expect(page.getByText('The end')).toBeAttached()
  await collect()
  await page.goto('/#folder-1/all/best/Story')
  await expect(button(page, 'Clear')).toBeVisible()
  await collect()
  await page.goto('/#feed-2/all')
  await expect(title(page)).toHaveText(longTitle)
  await collect()
  await openFeeds(page)
  await collect()
  const isNarrow = page.viewportSize()!.width < 1024
  expect(found).toMatchObject({
    'Mark unread': 'Mark unread (M)', Star: 'Star (S)', 'Open original': 'Open original (V)', Search: 'Search', Clear: 'Clear',
    'More actions': 'More actions', 'Collapse Science': 'Collapse Science', 'Actions for folder Science': 'Actions for folder Science',
    'Actions for Feed 1': 'Actions for Feed 1', 'Keyboard shortcuts': 'Keyboard shortcuts (?)', 'Open on phone': 'Open on phone', 'Appearance · system': 'Appearance · system',
    ...isNarrow && { 'Open feeds': 'Open feeds', 'Close navigation': 'Close navigation' },
    ...isPhone(page) && {
      'Back to list': 'Back to list', 'Previous article': 'Previous article (K)', 'Next article': 'Next article (J)',
      Refresh: 'Refresh (R)', Tags: 'Tags',
    },
  })

  await button(page, 'Collapse Science').click()
  expect(await point('Expand Science')).toBe('Expand Science')
  await button(page, 'Appearance · system').click()
  expect(await point('Appearance · light')).toBe('Appearance · light')
  // A shortcut that is off isn't offered.
  await button(page, 'Keyboard shortcuts').click()
  await page.getByRole('switch', { name: 'Use keyboard shortcuts' }).click()
  await page.keyboard.press('Escape')
  expect(await point('Keyboard shortcuts')).toBe('Keyboard shortcuts')
})

test('the layout fits the size', async ({ page }) => {
  await serve(page)
  await page.goto('/#library/all/120')
  await expect(page.getByRole('heading', { name: 'Story 120' })).toBeVisible()
  const { width } = page.viewportSize()!
  await expect(page.getByRole('region', { name: 'Entries' })).toBeVisible({ visible: width >= 768 })
  await expect(page.getByTestId('mobile-nav-toggle')).toBeVisible({ visible: width >= 768 && width < 1024 })
  await expect(page.getByRole('link', { name: /^Feed 1 / })).toBeVisible({ visible: width >= 1024 })
  await expect(button(page, 'Back to list')).toBeVisible({ visible: width < 768 })
})

test('the page title follows the visible heading', async ({ page }) => {
  const { entries } = await serve(page)
  entries[1].title = null
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/entries/119', async route => { await gate; await route.fallback() })
  await page.route('**/entries/118', route => route.fulfill({ status: 404 }))
  await page.route('**/entries/117', route => route.fulfill({ status: 500 }))
  await page.goto('/#library/all/120')
  for (const [id, heading] of [
    [120, 'Story 120'], [119, 'Loading article…'], [119, 'Untitled'],
    [118, 'This article no longer exists'], [117, 'Couldn’t load article'],
  ] as const) {
    await page.evaluate(id => { location.hash = 'library/all/' + id }, id)
    await expect(page.getByRole('region', { name: 'Reading pane' }).getByRole('heading', { name: heading })).toBeVisible()
    await expect(page).toHaveTitle(heading + ' · Food for Thought')
    if (heading === 'Loading article…') release()
  }
})

test('the skip link, landmarks and page title tell where you are', async ({ page }) => {
  await serve(page)
  await page.goto('/#feed-1/all')
  await expect(page).toHaveTitle('Feed 1 · Food for Thought')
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
  await expect(page).toHaveTitle('Story 120 · Food for Thought')
  // One main heading, also beside the list.
  await expect(title(page)).toHaveText(isPhone(page) ? 'Story 120' : 'Feed 1')
  await expect(page.getByRole('region', { name: 'Reading pane' })).toBeVisible()
  await page.goBack()
  await expect(page).toHaveTitle('Feed 1 · Food for Thought')
  await page.goto('/#problems')
  await expect(page).toHaveTitle('Feeds with problems · Food for Thought')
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
  expect(manifest).toMatchObject({ name: 'Food for Thought', display: 'standalone', start_url: '/' })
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

test('tag shortcut updates the article, count and filtered list', async ({ page }) => {
  const { entries } = await serve(page)
  let count = 0
  await page.route('**/api/tags', route => {
    const request = route.request()
    if (request.method() === 'PATCH') {
      expect(request.postDataJSON()).toEqual({ action: 'add', name: 'Local', ids: [120] })
      entries[0].tag_ids = [7]
      count++
      return route.fulfill({ status: 204 })
    }
    return route.fulfill({ json: count ? [{ id: 7, name: 'Local', count }] : [] })
  })
  await page.goto('/#library/all/120')
  await expect(button(page, 'Edit tags')).toBeVisible()
  await page.keyboard.press('t')
  await expect(page.getByLabel('Tag name')).toBeFocused()
  await page.keyboard.type('Local')
  await page.keyboard.press('Enter')
  await expect(page.getByText('Local', { exact: true })).toBeVisible()
  if (isPhone(page)) await button(page, 'Back to list').click()
  await openFeeds(page)
  await page.getByRole('link', { name: /#Local 1/ }).click()
  await expect(page).toHaveURL(/#tag-7\/all$/)
  await expect(page.getByRole('link', { name: /Story 120/ })).toBeVisible()
  await expect(page.getByRole('link', { name: /Story 118/ })).toHaveCount(0)
})

test('apply a tag to several loaded entries', async ({ page }) => {
  await serve(page, { entries: 3 })
  await page.goto('/')
  await button(page, 'Tags').click()
  await page.getByLabel('Loaded entries', { exact: true }).first().click()
  await page.getByText('Select all', { exact: true }).click()
  await page.keyboard.press('Escape')
  await page.getByLabel('Tag name').fill('Weekend')
  const sent = page.waitForRequest(request => request.method() === 'PATCH' && request.url().endsWith('/api/tags'))
  await button(page, 'Add tag').click()
  expect((await sent).postDataJSON()).toEqual({ action: 'add', name: 'Weekend', ids: [3, 2, 1] })
  await expect(page.getByText('Added Weekend to 3 entries', { exact: true }).first()).toBeVisible()
})

test('tag navigation keeps search terms, order and the open result', async ({ page }) => {
  const { entries } = await serve(page, { entries: 3 })
  entries[0].tag_ids = [7]
  await page.route('**/api/tags', route => route.fulfill({ json: [{ id: 7, name: 'Local', count: 1 }] }))
  await page.goto('/#library/all/best/Story')
  await openFeeds(page)
  await page.getByRole('link', { name: /#Local 1/ }).click()
  await expect(page).toHaveURL(/#tag-7\/all\/best\/Story$/)
  await expect(button(page, 'Mark all read')).toHaveCount(0)
  await button(page, 'Sort by date').click()
  await expect(page).toHaveURL(/#tag-7\/all\/date\/Story$/)
  const results = page.getByRole('region', { name: 'Entries' })
  await expect(results.locator('mark')).toHaveText('Story')
  await results.getByRole('link', { name: /Story 3/ }).click()
  await expect(page).toHaveURL(/#tag-7\/all\/date\/Story\/3$/)
  await page.reload()
  await expect(button(page, 'Edit tags')).toBeVisible()
  await expect(page.getByText('Local', { exact: true }).filter({ visible: true }).last()).toBeVisible()
})
