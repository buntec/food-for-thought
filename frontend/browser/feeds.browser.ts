import { expect, test, type Page, type Route } from '@playwright/test'
import { closeFeeds, isPhone, openFeeds } from './layout'
import type { AddFeed, ApiError, CssPage, CssPreview, Feed, Folder, RefreshResult, Subscription } from '../src/api.generated'

const error = (code: ApiError['code'], problem: ApiError['problem'] = null): ApiError =>
  ({ code, problem, message: 'technical', retry_after_seconds: null })
const journal: Feed = {
  id: 1, source: 'feed', url: 'https://journal.test/feed', title: 'Journal', custom_title: null, site_url: null, icon: null,
  folder_id: null, unread: 1, last_error: null, problem: null, fetch_interval_seconds: null,
  last_success_at: 1700000000, retry_after_until: null, gone_at: null, config: null,
}
const broken: Feed = { ...journal, id: 2, url: 'https://broken.test/rss', title: 'Broken', unread: 0,
  last_error: 'temporary HTTP failure: 404 Not Found', problem: 'not_found' }

type Handler = (body: never, route: Route) => unknown
/** Serves a small library. Handlers are keyed by method and path and can change it. */
async function open(page: Page, feeds: Feed[], handlers: Record<string, Handler> = {}, path = '/') {
  const library = { feeds, folders: [{ id: 5, name: 'Science', unread: 0 }] as Folder[], requests: [] as [string, unknown][] }
  // Like the server, number entries as they arrive and not by feed.
  const ids = new Map<string, number>()
  const entry = (feed: Feed, number: number) => {
    const title = `${feed.title} story ${number}`
    if (!ids.has(title)) ids.set(title, ids.size + 1)
    return { id: ids.get(title)!, title, feed_id: feed.id, tag_ids: [] as number[], read: false, starred: false, fetched_at: 1700000000, url: null }
  }
  const stories = new Map(feeds.map(feed => [feed.id, feed.unread]))
  await page.route('**/api/**', async route => {
    const request = route.request()
    const { pathname, searchParams } = new URL(request.url())
    const key = request.method() + ' ' + pathname.slice(5)
    const entries = () => library.feeds.flatMap(feed =>
      Array.from({ length: stories.get(feed.id) ?? feed.unread }, (_, i) => entry(feed, feed.id * 10 + i)))
      .sort((a, b) => b.id - a.id)
    // Live updates send one reload and then stay silent.
    if (key === 'GET events') return route.fulfill({ contentType: 'text/event-stream', body: 'retry: 600000\ndata: {"type":"reload"}\n\n' })
    if (key === 'POST entries/lookup') {
      const wanted = request.postDataJSON().ids as number[]
      return route.fulfill({ json: entries().filter(e => wanted.includes(e.id)) })
    }
    if (request.method() !== 'GET') library.requests.push([key + (searchParams.get('batch') ? ' batch' : ''), request.postDataJSON()])
    const handler = handlers[key]
    if (handler) {
      const json = await handler(request.postDataJSON() as never, route)
      if (json === undefined) return route.fulfill({ status: 204 })
      const code = (json as ApiError).code
      return route.fulfill({ status: code ? 422 : 200, json })
    }
    switch (key) {
      case 'GET health': return route.fulfill({ json: {} })
      case 'GET feeds': return route.fulfill({ json: library.feeds })
      case 'GET tags': return route.fulfill({ json: [] })
      case 'GET folders': return route.fulfill({ json: library.folders })
      case 'GET entries': {
        const id = Number(searchParams.get('feed_id'))
        const snapshot = Number(searchParams.get('snapshot') ?? Math.max(0, ...entries().map(e => e.id)))
        return route.fulfill({ json: { snapshot, next_before: null,
          entries: entries().filter(e => (!searchParams.has('tag_id') || e.tag_ids.includes(Number(searchParams.get('tag_id'))))
            && (!id || e.feed_id === id) && e.id <= snapshot
            && e.title.includes(searchParams.get('q') ?? '')) } })
      }
      default: return route.fulfill({ status: 404, json: error('not_found') })
    }
  })
  await page.goto(path)
  return { library, stories }
}

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
/** Clicks a button above the feeds. */
async function press(page: Page, name: string) {
  await openFeeds(page)
  await button(page, name).click()
}
const address = (page: Page) => page.getByLabel('Website or feed address')
async function act(page: Page, feed: string, action: string) {
  await openFeeds(page)
  await button(page, 'Actions for ' + feed).click()
  await page.getByRole('menuitem', { name: action }).click()
}

test('first run adds a feed chosen from a site', async ({ page }) => {
  const { library } = await open(page, [], {
    'POST feeds': ({ url }: { url: string }): Subscription | ApiError => {
      if (url === 'typo.test') return error('fetch_failed', 'unreachable')
      if (url === 'journal.test') return { kind: 'choices', choices: [
        { url: 'https://journal.test/broken', title: null, error: error('fetch_failed', 'server_error') },
        { url: 'https://journal.test/feed', title: 'Journal', error: null },
        { url: 'https://journal.test/comments', title: 'Comments', error: null },
      ] }
      library.feeds = [{ ...journal, id: 3, url, title: 'Comments' }]
      return { kind: 'subscribed', id: 3, created: true }
    },
  })
  await expect(page.getByRole('heading', { name: 'Add your first feed' })).toBeVisible()
  await expect(address(page)).toBeFocused()
  await address(page).fill('typo.test')
  await address(page).press('Enter')
  await expect(page.getByText('fft couldn’t reach the site')).toBeVisible()
  await address(page).fill('journal.test')
  await expect(page.getByText('fft couldn’t reach the site')).toHaveCount(0)
  await button(page, 'Find feed').click()
  await expect(page.getByRole('radio', { name: 'Journal', exact: true })).toBeChecked()
  await expect(page.getByText(/The site has a problem · /)).toBeVisible()
  await page.getByRole('radio', { name: 'Comments' }).check()
  await button(page, 'Add feed').click()
  await expect(page).toHaveURL(/#feed-3\/unread$/)
  await expect(page.getByRole('heading', { name: 'Comments', exact: true })).toBeVisible()
  await expect(page.getByText('Comments story 30')).toBeVisible()
  expect(library.requests.at(-1)).toEqual(['POST feeds', { url: 'https://journal.test/comments', folder_id: null }])
})

test('adds a feed to a new folder, created only once the feed is found', async ({ page }) => {
  const { library } = await open(page, [journal], {
    'POST feeds': ({ url }: { url: string }) => {
      if (url === 'empty.test') return error('not_feed')
      library.feeds = [journal, { ...journal, id: 3, title: 'News' }]
      return { kind: 'subscribed', id: 3, created: true }
    },
    'POST folders': ({ name }: { name: string }) => {
      library.folders.push({ id: 6, name, unread: 0 })
      return { id: 6 }
    },
    'PUT feeds/3': (settings: object) => { library.feeds = [journal, { ...library.feeds[1], ...settings }] },
  })
  await press(page, 'Add feed')
  const dialog = page.getByRole('dialog', { name: 'Add a feed' })
  await expect(address(page)).toBeFocused()
  await dialog.getByRole('combobox', { name: 'Folder' }).click()
  await page.getByRole('option', { name: 'New folder…' }).click()
  await address(page).fill('empty.test')
  await expect(button(page, 'Find feed')).toBeDisabled()
  await dialog.getByLabel('Folder name').fill('Daily')
  await button(page, 'Find feed').click()
  await expect(dialog.getByRole('alert')).toContainText('No feed found')
  await address(page).fill('news.test')
  await button(page, 'Find feed').click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByRole('link', { name: /^Daily/ })).toBeVisible()
  await expect(page).toHaveURL(/#feed-3\/unread$/)
  expect(library.requests).toEqual([
    ['POST feeds', { url: 'empty.test', folder_id: null }],
    ['POST feeds', { url: 'news.test', folder_id: null }],
    ['POST folders', { name: 'Daily' }],
    ['PUT feeds/3', { custom_title: null, folder_id: 6, fetch_interval_seconds: null }],
  ])
})

test('says when a feed is already followed', async ({ page }) => {
  const { library } = await open(page, [journal], {
    'POST feeds': () => ({ kind: 'subscribed', id: 1, created: false }),
  })
  await press(page, 'Add feed')
  await page.getByRole('combobox', { name: 'Folder' }).click()
  await page.getByRole('option', { name: 'Science' }).click()
  await address(page).fill('journal.test/feed')
  await address(page).press('Enter')
  // It is also announced to screen readers, joined with other messages.
  await expect(page.locator('[aria-live]').filter({ hasText: 'You already follow this feed.' })).toBeAttached()
  await expect(page.getByText('You already follow this feed. Its settings are unchanged.', { exact: true }).first()).toBeVisible()
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  expect(library.requests).toEqual([['POST feeds', { url: 'journal.test/feed', folder_id: 5 }]])
})

test('closing the dialog abandons a slow search', async ({ page }) => {
  let answer!: () => void
  const gate = new Promise<void>(resolve => { answer = resolve })
  await open(page, [journal], {
    'POST feeds': async () => { await gate; return { kind: 'subscribed', id: 1, created: false } },
  })
  await press(page, 'Add feed')
  await address(page).fill('slow.test')
  const aborted = page.waitForEvent('requestfailed')
  await address(page).press('Enter')
  await page.keyboard.press('Escape')
  await aborted
  await expect(page.getByRole('dialog', { name: 'Add a feed' })).toHaveCount(0)
  await expect(button(page, 'Add feed')).toBeFocused()
  answer()
  await press(page, 'Add feed')
  await expect(address(page)).toHaveValue('')
  await expect(page).not.toHaveURL(/#feed/)
})

const follow = (page: Page) => button(page, 'Follow a page without a feed').click()
const selector = (page: Page, name: string) => page.getByRole('dialog').getByLabel(name + ' selector')
const region = (page: Page) => page.getByRole('region', { name: 'Preview' })

test('follows a page without a feed after showing its matches', async ({ page }) => {
  const { library } = await open(page, [], {
    'POST feeds': ({ selectors }: AddFeed): Subscription | ApiError => {
      if (!selectors) return error('not_feed')
      library.feeds = [{ ...journal, id: 3, source: 'css', title: 'Harbour News' }]
      return { kind: 'subscribed', id: 3, created: true }
    },
    'POST feeds/preview': ({ selectors }: CssPage): CssPreview => ({
      title: 'Harbour News', count: selectors.date ? 12 : 1,
      matches: [
        { title: 'Lighthouse <b>opens</b>', url: 'https://harbour.test/lighthouse', published_at: selectors.date ? 1700000000 : null, excerpt: 'Climb the steps' },
        ...selectors.date ? [{ title: null, url: 'https://harbour.test/market', published_at: null, excerpt: '' }] : [],
      ],
      warnings: selectors.date ? ['could not parse 1 dates; expected an HTML date'] : [],
    }),
    'POST folders': ({ name }: { name: string }) => {
      library.folders.push({ id: 6, name, unread: 0 })
      return { id: 6 }
    },
    'PUT feeds/3': (settings: object) => { library.feeds = [{ ...library.feeds[0], ...settings }] },
  })
  await page.getByRole('combobox', { name: 'Folder' }).click()
  await page.getByRole('option', { name: 'New folder…' }).click()
  await page.getByLabel('Folder name').fill('Local')
  await address(page).fill('harbour.test/news')
  await address(page).press('Enter')
  await expect(page.getByText('No feed found')).toBeVisible()

  // The form takes over what was already entered.
  await follow(page)
  const dialog = page.getByRole('dialog', { name: 'Follow a page' })
  await expect(dialog.getByLabel('Page address')).toBeFocused()
  await expect(dialog.getByLabel('Page address')).toHaveValue('harbour.test/news')
  await expect(dialog.getByLabel('Folder name')).toHaveValue('Local')
  await expect(button(page, 'Preview')).toBeDisabled()
  await selector(page, 'Item').fill(' article ')
  await selector(page, 'Content').fill('.summary')
  await selector(page, 'Content').press('Enter')
  await expect(region(page)).toBeFocused()
  await expect(region(page)).toBeInViewport()
  await expect(region(page)).toContainText('1 article')
  await expect(region(page).getByRole('link', { name: 'Lighthouse <b>opens</b>' })).toHaveAttribute('href', 'https://harbour.test/lighthouse')
  await expect(region(page)).toContainText('Climb the steps')
  await expect(region(page)).not.toContainText('No date')
  await expect(region(page)).not.toContainText('missed')
  // Nothing happens before the matches were seen and confirmed.
  await page.keyboard.press('Enter')
  expect(library.requests.map(([key]) => key)).toEqual(['POST feeds', 'POST feeds/preview'])

  // A change needs another preview.
  await selector(page, 'Date').fill('time')
  await expect(region(page)).toHaveCount(0)
  await button(page, 'Preview').click()
  await expect(region(page)).toContainText('12 articles, starting with these 2')
  await expect(region(page)).toContainText('The selectors missed some details')
  await expect(region(page)).toContainText('Could not parse 1 dates; expected an HTML date.')
  await expect(region(page).getByRole('listitem').last()).toContainText(/Untitled.*No date.*Content without text/)
  await expect(page.locator('[aria-live]').filter({ hasText: 'Found 12 articles. The selectors missed some details.' })).toBeAttached()
  await button(page, 'Add feed').click()
  await expect(dialog).toHaveCount(0)
  await expect(page).toHaveURL(/#feed-3\/unread$/)
  await expect(page.getByText('Harbour News story 30')).toBeVisible()
  const selectors = { item: 'article', link: 'a', title: null, date: 'time', content: '.summary' }
  expect(library.requests.slice(1)).toEqual([
    ['POST feeds/preview', { url: 'harbour.test/news', selectors: { ...selectors, date: null } }],
    ['POST feeds/preview', { url: 'harbour.test/news', selectors }],
    ['POST feeds', { url: 'harbour.test/news', selectors, folder_id: null }],
    ['POST folders', { name: 'Local' }],
    ['PUT feeds/3', { custom_title: null, folder_id: 6, fetch_interval_seconds: null }],
  ])
})

test('explains which selector or address doesn’t work', async ({ page }) => {
  const wrong = (selector: ApiError['selector'], message: string): ApiError => ({ ...error('bad_selector', 'other'), selector, message })
  let refusal: ApiError | null = wrong('item', 'item selector "li" matched nothing on the page')
  const { library } = await open(page, [journal], {
    'POST feeds/preview': ({ url, selectors }: CssPage): CssPreview | ApiError => {
      if (url === 'typo.test') return error('fetch_failed', 'unreachable')
      if (url === 'deep.test') return wrong(undefined, 'HTML nesting exceeds parser limit')
      if (selectors.item === '.none') return wrong('item', 'item selector ".none" matched nothing on the page')
      if (selectors.date === '[') return wrong('date', 'date selector "[": invalid CSS selector')
      return { title: null, count: 1, warnings: [], matches: [{ title: 'One', url: 'https://a.test/1', published_at: null, excerpt: null }] }
    },
    'POST feeds': () => refusal ?? { kind: 'subscribed', id: 1, created: false },
  })
  await press(page, 'Add feed')
  await follow(page)
  const dialog = page.getByRole('dialog', { name: 'Follow a page' })
  const url = dialog.getByLabel('Page address')
  await url.fill('typo.test')
  await selector(page, 'Item').fill('.none')
  await button(page, 'Preview').click()
  await expect(dialog.getByRole('alert')).toContainText('fft couldn’t reach the site')
  await expect(dialog.getByRole('alert')).toBeInViewport({ ratio: 0.9 })
  await url.fill('deep.test')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  await url.press('Enter')
  await expect(dialog.getByRole('alert')).toContainText('The selectors don’t work on this page')
  await expect(dialog.getByRole('alert')).toContainText('HTML nesting exceeds parser limit.')

  // An error about one selector is shown there.
  await url.fill('page.test')
  await url.press('Enter')
  await expect(selector(page, 'Item')).toBeFocused()
  await expect(selector(page, 'Item')).toHaveAttribute('aria-invalid', 'true')
  await expect(selector(page, 'Item')).toHaveAccessibleDescription(/Item selector "\.none" matched nothing on the page\./)
  await expect(dialog.getByRole('alert')).toHaveText(['Item selector ".none" matched nothing on the page.'])
  await selector(page, 'Item').fill('li')
  await expect(selector(page, 'Item')).not.toHaveAttribute('aria-invalid', 'true')
  await selector(page, 'Date').fill('[')
  await button(page, 'Preview').click()
  await expect(selector(page, 'Date')).toBeFocused()
  await expect(dialog).toContainText('Date selector "[": invalid CSS selector.')
  await selector(page, 'Date').fill('')
  await button(page, 'Preview').click()
  await expect(region(page)).toContainText('page.test')

  // The page can change between the preview and subscribing.
  await dialog.getByRole('button', { name: 'Add feed' }).click()
  await expect(selector(page, 'Item')).toBeFocused()
  await expect(region(page)).toHaveCount(0)
  await button(page, 'Preview').click()
  await expect(region(page)).toBeFocused()
  // Also for a problem that no single selector causes.
  const banner = dialog.getByRole('alert').filter({ hasText: 'HTML nesting exceeds parser limit.' })
  refusal = wrong(undefined, 'HTML nesting exceeds parser limit')
  await dialog.getByRole('button', { name: 'Add feed' }).click()
  await expect(banner).toBeVisible()
  await expect(region(page)).toHaveCount(0)
  await expect(dialog.getByRole('button', { name: 'Add feed' })).toHaveCount(0)
  await expect(banner).toBeInViewport({ ratio: 0.9 })
  refusal = null
  const previews = () => library.requests.filter(([key]) => key === 'POST feeds/preview').length
  const before = previews()
  await button(page, 'Preview').click()
  await expect(region(page)).toBeFocused()
  expect(previews()).toBe(before + 1)
  await expect(banner).toHaveCount(0)
  await expect(dialog).not.toContainText('matched nothing')
  await dialog.getByRole('button', { name: 'Add feed' }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByText('You already follow this feed. Its settings are unchanged.', { exact: true }).first()).toBeVisible()
  expect(library.requests.filter(([key]) => key === 'POST feeds')).toHaveLength(3)
})

test('closing the dialog abandons a slow preview', async ({ page }) => {
  let answer!: () => void
  const gate = new Promise<void>(resolve => { answer = resolve })
  await open(page, [journal], { 'POST feeds/preview': async () => { await gate; return { title: null, count: 0, matches: [], warnings: [] } } })
  await press(page, 'Add feed')
  await follow(page)
  await page.getByLabel('Page address').fill('slow.test')
  await selector(page, 'Item').fill('article')
  const aborted = page.waitForEvent('requestfailed')
  await selector(page, 'Item').press('Enter')
  await expect(page.getByLabel('Page address')).toHaveAttribute('readonly')
  await page.keyboard.press('Escape')
  await aborted
  await expect(page.getByRole('dialog', { name: 'Follow a page' })).toHaveCount(0)
  await expect(button(page, 'Add feed')).toBeFocused()
  answer()
  await press(page, 'Add feed')
  await expect(address(page)).toHaveValue('')
})

test('the folder can’t change while a feed is being added', async ({ page }) => {
  const gates: (() => void)[] = []
  const { library } = await open(page, [journal], {
    'POST feeds/preview': () => ({ title: null, count: 1, warnings: [], matches: [{ title: 'One', url: null, published_at: null, excerpt: null }] }),
    'POST feeds': async () => { await new Promise<void>(resolve => { gates.push(resolve) }); return error('fetch_failed', 'timed_out') },
  })
  await press(page, 'Add feed')
  for (const isPage of [false, true]) {
    if (isPage) await follow(page)
    const dialog = page.getByRole('dialog', { name: isPage ? 'Follow a page' : 'Add a feed' })
    const folder = dialog.getByRole('combobox', { name: 'Folder' })
    await dialog.getByLabel(isPage ? 'Page address' : 'Website or feed address').fill('page.test')
    if (isPage) {
      await selector(page, 'Item').fill('article')
      await button(page, 'Preview').click()
      await expect(region(page)).toBeFocused()
    }
    const submit = dialog.getByRole('button', { name: isPage ? 'Add feed' : 'Find feed' })
    const count = gates.length
    await submit.click()
    await expect.poll(() => gates.length).toBe(count + 1)
    await expect(folder).toBeDisabled()
    gates.at(-1)!()
    // The choice can be changed again for the next attempt.
    await expect(folder).toBeEnabled()
    await folder.click()
    await page.getByRole('option', { name: 'New folder…' }).click()
    await dialog.getByLabel('Folder name').fill('Local')
    await submit.click()
    await expect.poll(() => gates.length).toBe(count + 2)
    await expect(folder).toBeDisabled()
    await expect(dialog.getByLabel('Folder name')).toHaveAttribute('readonly')
    gates.at(-1)!()
    await expect(dialog.getByLabel('Folder name')).not.toHaveAttribute('readonly')
    await folder.click()
    await page.getByRole('option', { name: 'No folder' }).click()
  }
  expect(library.requests.filter(([key]) => key === 'POST feeds')).toHaveLength(4)
})

test('explains a page whose selectors no longer match', async ({ page }) => {
  await open(page, [{ ...journal, source: 'css', title: 'Harbour News', last_error: 'item selector "article" matched nothing on the page', problem: 'other' }],
    {}, '/#problems')
  const problem = page.getByRole('region', { name: 'Problem with Harbour News' })
  await expect(problem).toContainText('fft couldn’t read this page')
  await expect(problem).toContainText('its CSS selectors no longer match')
  await expect(problem.getByRole('button', { name: 'Change address' })).toHaveCount(0)
})

test('edits title, folder and interval', async ({ page }) => {
  let refuse = true
  const { library } = await open(page, [journal], {
    'PUT feeds/1': (settings: object) => {
      if (refuse) return error('internal')
      library.feeds = [{ ...journal, ...settings }]
    },
  })
  await act(page, 'Journal', 'Edit…')
  const dialog = page.getByRole('dialog', { name: 'Edit feed' })
  await expect(dialog.getByLabel('Title')).toBeFocused()
  await dialog.getByLabel('Title').fill(' My journal ')
  await dialog.getByRole('combobox', { name: 'Folder' }).click()
  await page.getByRole('option', { name: 'Science' }).click()
  await dialog.getByRole('combobox', { name: 'Check for new articles' }).click()
  await page.getByRole('option', { name: 'Every 6 hours' }).click()
  await button(page, 'Save').click()
  await expect(dialog.getByText('fft couldn’t do that')).toBeVisible()
  refuse = false
  await button(page, 'Save').click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByRole('link', { name: /^My journal/ })).toBeVisible()
  await expect(button(page, 'Actions for My journal')).toBeFocused()
  expect(library.requests.at(-1)).toEqual(['PUT feeds/1',
    { custom_title: 'My journal', folder_id: 5, fetch_interval_seconds: 21600 }])
  await act(page, 'My journal', 'Edit…')
  await expect(dialog.getByRole('combobox', { name: 'Check for new articles' })).toContainText('Every 6 hours')
})

test('removes a feed only after confirmation', async ({ page }) => {
  const { library } = await open(page, [journal, { ...journal, id: 4, title: 'Other' }, { ...journal, id: 5, title: 'Third' }], {
    'DELETE feeds/1': () => { library.feeds = library.feeds.filter(feed => feed.id !== 1) },
    'DELETE feeds/5': () => { library.feeds = library.feeds.filter(feed => feed.id !== 5) },
  }, '/#feed-1/all')
  await act(page, 'Journal', 'Remove…')
  const dialog = page.getByRole('alertdialog', { name: 'Remove Journal?' })
  await expect(dialog).toContainText('including starred ones')
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  await expect(dialog).toHaveCount(0)
  expect(library.requests).toEqual([])
  await act(page, 'Journal', 'Remove…')
  await dialog.getByRole('button', { name: 'Remove' }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page).toHaveURL(/#library\/unread$/)
  await expect(page.getByText('Other story 40')).toBeVisible()
  await expect(page.getByText('Journal')).toHaveCount(0)
  // The menu that opened the dialog has gone.
  await expect(page.locator(':focus')).toBeVisible()
  await act(page, 'Third', 'Remove…')
  await page.getByRole('alertdialog').getByRole('button', { name: 'Remove' }).click()
  await expect(page.getByText('Third')).toHaveCount(0)
  await expect(page.locator(':focus')).toBeVisible()
})

test('explains a failing feed and lets the user retry, fix or remove it', async ({ page }) => {
  const { library } = await open(page, [journal, broken], {
    'POST feeds/2/refresh': () => ({ feed_id: 2, added: 0, retry_at: null, error: error('fetch_failed', 'not_found') }),
    'PUT feeds/2/url': ({ url }: { url: string }) => {
      if (url.includes('journal')) return error('conflict')
      library.feeds = [journal, { ...broken, url, last_error: null, problem: null }]
      return { kind: 'subscribed', id: 2, created: false }
    },
    'DELETE feeds/2': () => undefined,
  })
  await openFeeds(page)
  await page.getByRole('link', { name: /^Broken/ }).click()
  await closeFeeds(page)
  await button(page, 'There’s nothing at this address').click()
  await expect(page.getByRole('dialog', { name: 'There’s nothing at this address' })).toContainText('Check it for typos.')
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await openFeeds(page)
  await expect(page.getByRole('link', { name: 'Broken Has a problem 0 unread' })).toBeVisible()
  const problem = page.getByRole('region', { name: 'Problem with Broken' })
  await page.getByRole('link', { name: /^Feeds with problems/ }).click()
  await expect(problem).toContainText('Broken: There’s nothing at this address')
  await expect(page.getByRole('region', { name: /^Problem/ })).toHaveCount(1)
  await closeFeeds(page)
  await problem.getByRole('button', { name: 'Retry' }).click()
  await openFeeds(page)
  // The message is also announced, as it would be hidden while the drawer is closed.
  await expect(page.getByText('Couldn’t refresh Broken.').first()).toBeVisible()
  await closeFeeds(page)
  await problem.getByRole('button', { name: 'Remove feed' }).click()
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click()
  await problem.getByRole('button', { name: 'Change address' }).click()
  await expect(address(page)).toHaveValue(broken.url)
  await address(page).fill(journal.url)
  await address(page).press('Enter')
  await expect(page.getByText('You already follow this feed')).toBeVisible()
  await address(page).fill('broken.test')
  await address(page).press('Enter')
  await expect(page.getByRole('heading', { name: 'All feeds are working' })).toBeVisible()
  await openFeeds(page)
  await expect(page.getByText('Couldn’t refresh Broken.')).toHaveCount(0)
  await expect(page.getByRole('link', { name: /^Feeds with problems/ })).toHaveCount(0)
  expect(library.requests.map(([key]) => key)).toEqual(['POST feeds/2/refresh', 'PUT feeds/2/url', 'PUT feeds/2/url'])
})

test('refreshes all feeds with progress and offers new articles', async ({ page }) => {
  const feeds = Array.from({ length: 5 }, (_, i): Feed => ({ ...journal, id: i + 1, title: 'Feed ' + (i + 1) }))
  feeds[4] = { ...feeds[4], gone_at: 1, last_error: 'feed gone: 410 Gone', problem: 'gone' }
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  let active = 0
  let most = 0
  const refresh = (id: number, result: Partial<RefreshResult>, slow = false): Record<string, Handler> => ({
    [`POST feeds/${id}/refresh`]: async () => {
      most = Math.max(most, ++active)
      if (slow) await gate
      active--
      if (result.added) stories.set(id, 1 + result.added)
      return { feed_id: id, added: 0, error: null, retry_at: null, ...result }
    },
  })
  const { library, stories } = await open(page, feeds, {
    ...refresh(1, { added: 2 }), ...refresh(2, { error: error('fetch_failed', 'timed_out') }),
    ...refresh(3, { error: error('rate_limited'), retry_at: 4000000000 }), ...refresh(4, {}, true),
    ...refresh(5, { error: error('gone') }),
  })
  await expect(page.getByText('Feed 1 story 10')).toBeVisible()
  await press(page, 'Refresh all')
  await expect(page.getByText('4 of 5')).toBeVisible()
  await expect(button(page, 'Refresh all')).toBeDisabled()
  release()
  await expect(page.getByText('2 new articles. 1 feed couldn’t be refreshed.')).toBeVisible()
  // The list stays put until the user asks for the new articles.
  await expect(page.getByText('Feed 1 story 11')).toHaveCount(0)
  // This list has them all, so the notice beside its tabs is the only offer.
  await expect(button(page, 'Show')).toHaveCount(0)
  await closeFeeds(page)
  await button(page, '2 new entries').click()
  await expect(page.getByText('Feed 1 story 11')).toBeVisible()
  await expect(page.getByText('2 new articles. 1 feed couldn’t be refreshed.')).toHaveCount(0)
  expect(library.requests).toHaveLength(5)
  // The server decides under its lock which feeds to leave alone.
  expect(library.requests.every(([key]) => key.endsWith(' batch'))).toBe(true)
  expect(most).toBeLessThanOrEqual(3)
})

test('refreshes one feed and respects its publisher’s deadline', async ({ page }) => {
  await open(page, [journal], {
    'POST feeds/1/refresh': () => ({ feed_id: 1, added: 0, error: error('rate_limited'), retry_at: 4000000000 }),
  })
  await act(page, 'Journal', 'Refresh')
  await expect(page.getByText(/The site asked fft to wait until/)).toBeVisible()
  await button(page, 'Dismiss').click()
  await expect(button(page, 'Refresh all')).toBeFocused()
  await expect(page.getByText(/The site asked fft to wait until/)).toHaveCount(0)
})

test('counts a feed that turns out to be gone as a failure, alone and with others', async ({ page }) => {
  const other = { ...journal, id: 2, title: 'Other' }
  const { library } = await open(page, [journal, other], {
    'POST feeds/1/refresh': () => ({ feed_id: 1, added: 0, error: error('gone', 'gone'), retry_at: null }),
    'POST feeds/2/refresh': () => ({ feed_id: 2, added: 0, error: null, retry_at: null }),
  })
  await act(page, 'Journal', 'Refresh')
  await expect(page.getByText('Couldn’t refresh Journal.')).toBeVisible()
  await press(page, 'Refresh all')
  await expect(page.getByText('No new articles. 1 feed couldn’t be refreshed.')).toBeVisible()
  expect(library.requests[0][0]).toBe('POST feeds/1/refresh')
})

test('Show opens a list that has the new articles', async ({ page }) => {
  const other = { ...journal, id: 2, title: 'Other' }
  const { stories } = await open(page, [journal, other], Object.fromEntries([1, 2].map(id =>
    [`POST feeds/${id}/refresh`, () => {
      stories.set(id, stories.get(id)! + 1)
      return { feed_id: id, added: 1, error: null, retry_at: null }
    }])), '/#feed-1/all')
  await act(page, 'Other', 'Refresh')
  await button(page, 'Show').click()
  await expect(page).toHaveURL(/#feed-2\/unread$/)
  await expect(page.getByText('Other story 21')).toBeVisible()
  await closeFeeds(page)
  await button(page, 'Starred').click()
  await act(page, 'Other', 'Refresh')
  await button(page, 'Show').click()
  await expect(page).toHaveURL(/#feed-2\/unread$/)
  await press(page, 'Refresh all')
  await button(page, 'Show').click()
  await expect(page).toHaveURL(/#library\/unread$/)
  await expect(page.getByText('Journal story 11')).toBeVisible()
  await closeFeeds(page)
  await button(page, 'All').click()
  await act(page, 'Journal', 'Refresh')
  await closeFeeds(page)
  await button(page, '1 new entry').click()
  await expect(page.getByText('Journal story 12')).toBeVisible()
  await expect(page).toHaveURL(/#library\/all$/)
})

test('a list requested before a change cannot undo it', async ({ page }) => {
  const delayed: Route[] = []
  const { library } = await open(page, [], {
    'POST feeds': () => {
      library.feeds = [{ ...journal, id: 3 }]
      return { kind: 'subscribed', id: 3, created: true }
    },
  }, '/#library/all')
  await expect(page.getByRole('heading', { name: 'Add your first feed' })).toBeVisible()
  library.feeds = [{ ...journal, id: 1, title: 'Old' }]
  let hold = true
  await page.route(/\/api\/(feeds|entries\?.*)$/, async route => {
    if (!hold || route.request().method() !== 'GET') return route.fallback()
    delayed.push(route)
  })
  await page.reload()
  await expect.poll(() => delayed.some(route => route.request().url().endsWith('/feeds'))).toBe(true)
  await press(page, 'Add feed')
  await address(page).fill('journal.test')
  hold = false
  await address(page).press('Enter')
  await expect(page).toHaveURL(/#feed-3\/unread$/)
  // The abandoned requests answer last, with the library as it was.
  for (const route of delayed) await route.fulfill({ json: [] }).catch(() => {})
  await expect(page.getByRole('link', { name: 'Journal 1 unread', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Add your first feed' })).toHaveCount(0)
})

test('a lost connection waits for running refreshes and keeps their results', async ({ page }) => {
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  const feeds = [1, 2, 3, 4, 5].map(id => ({ ...journal, id, title: 'Feed ' + id }))
  const ok = (id: number, added: number) => ({ feed_id: id, added, error: null, retry_at: null })
  const { library, stories } = await open(page, feeds, {
    'POST feeds/1/refresh': async () => { await gate; stories.set(1, 3); return ok(1, 2) },
    'POST feeds/2/refresh': async () => { await gate; return ok(2, 0) },
  })
  await page.route('**/feeds/3/refresh*', route => route.abort())
  const lost = page.waitForEvent('requestfailed')
  await press(page, 'Refresh all')
  await lost
  await expect(button(page, 'Refresh all')).toBeDisabled()
  await expect(page.getByText('0 of 5')).toBeVisible()
  release()
  await expect(page.getByText(/^2 new articles, but not all feeds were refreshed\. Couldn’t reach fft/)).toBeVisible()
  await expect(button(page, '2 new entries')).toBeVisible()
  // Feeds 4 and 5 never started.
  expect(library.requests).toHaveLength(2)
})

test('a failed change of address updates what the reader says about the feed', async ({ page }) => {
  const { library } = await open(page, [journal, broken], {
    'PUT feeds/2/url': () => {
      library.feeds = [journal, { ...broken, gone_at: 1, problem: 'gone' }]
      return error('gone', 'gone')
    },
  }, '/#feed-2/all')
  await button(page, 'There’s nothing at this address').click()
  await button(page, 'Change address').click()
  await button(page, 'Find feed').click()
  await expect(page.getByRole('dialog').getByRole('alert')).toContainText('This feed was removed')
  await button(page, 'Cancel').click()
  await button(page, 'This feed was removed').click()
  await expect(page.getByRole('dialog')).toContainText('fft no longer checks this one')
})

test('Show ignores a feed removed after the refresh', async ({ page }) => {
  const { library, stories } = await open(page, [journal, { ...journal, id: 2, title: 'Other' }], {
    'POST feeds/1/refresh': () => {
      stories.set(1, 2)
      return { feed_id: 1, added: 1, error: null, retry_at: null }
    },
    'DELETE feeds/1': () => { library.feeds = library.feeds.slice(1) },
  }, '/#feed-1/starred')
  await act(page, 'Journal', 'Refresh')
  await expect(button(page, 'Show')).toBeVisible()
  await act(page, 'Journal', 'Remove…')
  await button(page, 'Remove').click()
  await expect(page.getByRole('alertdialog')).toHaveCount(0)
  await expect(page).toHaveURL(/#library\/unread$/)
  await expect(page.getByText('Other story 20')).toBeVisible()
  await expect(button(page, 'Show')).toHaveCount(0)
})

test('moving a feed out of an open folder keeps the other rows in place', async ({ page }) => {
  const feeds = [{ ...journal, folder_id: 5 }, { ...journal, id: 2, title: 'Other', folder_id: 5 }]
  const { library, stories } = await open(page, feeds, {
    'PUT feeds/1': (settings: object) => {
      library.feeds = [{ ...library.feeds[0], ...settings }, library.feeds[1]]
      stories.set(2, 2)
    },
  }, '/#folder-5/all')
  await expect(page.getByText('Journal story 10')).toBeVisible()
  await act(page, 'Journal', 'Edit…')
  await page.getByRole('dialog').getByRole('combobox', { name: 'Folder' }).click()
  await page.getByRole('option', { name: 'No folder' }).click()
  await button(page, 'Save').click()
  await expect(page.getByText('Journal story 10')).toHaveCount(0)
  await expect(page.getByText('Other story 20')).toBeVisible()
  // An article that arrived meanwhile is offered and not added.
  await expect(button(page, '1 new entry')).toBeVisible()
  await expect(page.getByText('Other story 21')).toHaveCount(0)
})

test('tag links preserve Unread and refresh offers arrivals outside the tag', async ({ page }) => {
  const { stories } = await open(page, [journal], {
    'GET tags': () => [{ id: 7, name: 'Local', count: 0 }],
    'POST feeds/1/refresh': () => {
      stories.set(1, 3)
      return { feed_id: 1, added: 2, error: null, retry_at: null }
    },
  })
  await openFeeds(page)
  await page.getByRole('link', { name: /#Local/ }).click()
  await expect(page).toHaveURL(/#tag-7\/unread$/)
  await expect(page.getByRole('heading', { name: 'All caught up' })).toBeVisible()
  await press(page, 'Refresh all')
  await expect(button(page, 'Show')).toBeVisible()
  await closeFeeds(page)
  await page.keyboard.press('.')
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  await expect(page.getByText('Journal story 12')).toBeVisible()
})

test('rename with Enter and retain focus after deleting the last tag', async ({ page }) => {
  let tags = [{ id: 7, name: 'Local', count: 0 }]
  const { library } = await open(page, [journal], {
    'GET tags': () => tags,
    'PATCH tags': ({ action, name }: { action: string, name: string }) => {
      tags = action === 'delete' ? [] : [{ ...tags[0], name }]
    },
  })
  async function manage(name: string) {
    await press(page, 'Manage tags')
    const dialog = page.getByRole('dialog', { name: 'Manage tags' })
    await dialog.getByRole('button', { name: /^Tag Select/ }).click()
    await page.getByRole('option', { name }).click()
  }
  await manage('Local')
  await page.getByLabel('New name or existing tag to merge into').fill('City')
  await page.keyboard.press('Enter')
  await expect(page.getByRole('link', { name: /#City/ })).toBeVisible()
  await manage('City')
  await button(page, 'Delete tag…').click()
  await button(page, 'Confirm deletion').click()
  await expect(button(page, 'Manage tags')).toHaveCount(0)
  await expect(button(page, isPhone(page) ? 'Refresh all' : 'Unread')).toBeFocused()
  expect(library.requests).toEqual([
    ['PATCH tags', { action: 'rename', id: 7, name: 'City' }],
    ['PATCH tags', { action: 'delete', id: 7 }],
  ])
})

test('Show reaches new articles outside the current search', async ({ page }) => {
  const { stories } = await open(page, [journal], {
    'POST feeds/1/refresh': () => {
      stories.set(1, 2)
      return { feed_id: 1, added: 1, error: null, retry_at: null }
    },
  }, '/#library/all/best/railway')
  await expect(page.getByRole('heading', { name: 'No matching entries' })).toBeVisible()
  await press(page, 'Refresh all')
  await button(page, 'Show').click()
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  await expect(page.getByText('Journal story 11')).toBeVisible()
})

test('feed retention previews before saving and invalidates on edit', async ({ page }) => {
  const { library } = await open(page, [journal], {
    'POST retention': ({ confirm }: { confirm: string | null }) => ({
      current: 'count:50', default_policy: 'forever', count: 1, examples: ['1 · Old story'], token: 'preview', saved: !!confirm,
    }),
  })
  await act(page, 'Journal', 'Retention…')
  await button(page, 'Preview cleanup').click()
  await expect(page.getByRole('dialog', { name: 'Entry retention' }).getByText('Would delete 1 entry now.').first()).toBeVisible()
  await expect(page.getByText('1 · Old story')).toBeVisible()
  await page.getByLabel('Entries per feed', { exact: true }).fill('10')
  await expect(button(page, 'Save retention')).toHaveCount(0)
  await button(page, 'Preview cleanup').click()
  await button(page, 'Save retention').click()
  await expect(page.getByRole('dialog', { name: 'Entry retention' })).toHaveCount(0)
  expect(library.requests.at(-1)).toEqual(['POST retention', { feed: 1, policy: 'count:10', confirm: 'preview' }])
})

test('inheriting an unlimited default previews keeping everything', async ({ page }) => {
  await open(page, [journal], {
    'POST retention': () => ({
      current: 'inherit', default_policy: 'forever', count: 0, examples: [], token: 'preview', saved: false,
    }),
  })
  await act(page, 'Journal', 'Retention…')
  await expect(page.getByText(/Cleanup waits 24 hours/)).toBeVisible()
  await button(page, 'Preview cleanup').click()
  await expect(page.getByRole('dialog', { name: 'Entry retention' }).getByText(/No entries will expire/).first()).toBeVisible()
})
