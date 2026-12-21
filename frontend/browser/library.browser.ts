import { expect, test, type Locator, type Page } from '@playwright/test'
import type { Feed, Folder, ImportReport } from '../src/api.generated'
import { serve } from './fixture'
import { openFeeds, settle } from './layout'

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
const feed = (id: number, title: string, folder_id: number | null = null, source = 'feed'): Feed => ({
  id, source, url: `https://${title.toLowerCase()}.test/feed`, title, custom_title: null, site_url: null, icon: null,
  folder_id, unread: id, last_error: null, problem: null, fetch_interval_seconds: null,
  last_success_at: 1700000000, retry_after_until: null, gone_at: null, config: null,
})
const feedsOf = (dialog: Locator) => dialog.getByRole('button', { name: /^Feeds/ })

/** A library that folders can be changed in, like the server's. */
async function open(page: Page, feeds: Feed[], folders: Folder[], path = '/') {
  const library = { feeds, folders, requests: [] as [string, unknown][], failing: '', retry: 600000, report: null as ImportReport | null }
  await page.route('**/api/**', route => {
    const request = route.request()
    const key = request.method() + ' ' + new URL(request.url()).pathname.slice(5)
    if (key === 'GET events') return route.fulfill({ contentType: 'text/event-stream', body: `retry: ${library.retry}\ndata: {"type":"reload"}\n\n` })
    if (key === 'GET feeds') return route.fulfill({ json: library.feeds })
    if (key === 'GET folders') return route.fulfill({ json: library.folders })
    if (key === 'GET tags') return route.fulfill({ json: [] })
    if (key === 'GET entries') return route.fulfill({ json: { entries: [], snapshot: 0, next_before: null } })
    if (key === 'GET opml') {
      return route.fulfill({ body: '<opml/>', headers: { 'content-disposition': 'attachment; filename="food-for-thought.opml"' } })
    }
    if (request.method() === 'GET') return route.fulfill({ json: {} })
    if (key === 'POST opml') {
      library.requests.push([key, request.postData()])
      if (library.report) return route.fulfill({ json: library.report })
      return route.fulfill({ status: 400, json: {
        code: 'invalid_opml', message: 'invalid OPML at line 3: missing opml body', problem: null, retry_after_seconds: null } })
    }
    const body = request.postDataJSON()
    library.requests.push([key, body])
    if (library.failing === key) {
      return route.fulfill({ status: 500, json: { code: 'internal', message: '', problem: null, retry_after_seconds: null } })
    }
    const id = Number(key.split('/')[1])
    if (key === 'POST folders') {
      library.folders = [...library.folders, { id: 9, name: body.name, unread: 0 }]
      return route.fulfill({ json: { id: 9 } })
    }
    if (/^POST folders\/\d+\/feeds$/.test(key)) {
      library.feeds = library.feeds.map(feed => body.add.includes(feed.id) ? { ...feed, folder_id: id }
        : body.remove.includes(feed.id) && feed.folder_id === id ? { ...feed, folder_id: null } : feed)
    } else if (key.startsWith('PUT folders/')) {
      library.folders = library.folders.map(folder => folder.id === id ? { ...folder, name: body.name } : folder)
    } else if (key.startsWith('DELETE folders/')) {
      library.folders = library.folders.filter(folder => folder.id !== id)
      library.feeds = library.feeds.map(feed => feed.folder_id === id ? { ...feed, folder_id: null } : feed)
    }
    return route.fulfill({ status: 204 })
  })
  await page.goto(path)
  return library
}

async function more(page: Page, item: string) {
  await openFeeds(page)
  await button(page, 'More actions').click()
  await page.getByRole('menuitem', { name: item }).click()
}

test('creates a folder with feeds, and continues after a failure', async ({ page }) => {
  const library = await open(page, [feed(1, 'Journal'), feed(2, 'News', 5), feed(3, 'Other')], [{ id: 5, name: 'Science', unread: 0 }])
  await more(page, 'New folder…')
  const dialog = page.getByRole('dialog', { name: 'New folder' })
  const name = dialog.getByRole('textbox', { name: 'Name' })
  await expect(name).toBeFocused()
  await expect(button(page, 'Create folder')).toBeDisabled()
  await name.fill(' Science ')
  await expect(dialog.getByText('There’s already a folder with this name.').first()).toBeVisible()
  await expect(button(page, 'Create folder')).toBeDisabled()
  await name.fill(' Daily ')
  await feedsOf(dialog).click()
  await page.getByRole('option', { name: 'Journal' }).click()
  await page.getByRole('option', { name: 'News (in Science)' }).click()
  await page.keyboard.press('Escape')
  await expect(dialog.getByText('2 feeds')).toBeVisible()
  library.failing = 'POST folders/9/feeds'
  await button(page, 'Create folder').click()
  await expect(dialog.getByRole('alert').filter({ hasText: 'fft couldn’t do that' })).toBeVisible()
  library.failing = ''
  // The folder exists by now. Changing the selection before the retry counts too.
  await feedsOf(dialog).click()
  await page.getByRole('option', { name: 'Journal' }).click()
  await page.getByRole('option', { name: 'Other' }).click()
  await page.keyboard.press('Escape')
  await button(page, 'Create folder').click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByRole('link', { name: /^Daily 5 unread/ })).toBeVisible()
  await expect(button(page, 'More actions')).toBeFocused()
  expect(library.requests).toEqual([
    ['POST folders', { name: 'Daily' }],
    ['POST folders/9/feeds', { add: [1, 2], remove: [] }],
    ['POST folders/9/feeds', { add: [2, 3], remove: [] }],
  ])
})

test('a failed change of feeds leaves them as they were for the retry', async ({ page }) => {
  const library = await open(page, [feed(1, 'Journal', 5), feed(2, 'News')], [{ id: 5, name: 'Science', unread: 0 }])
  await openFeeds(page)
  await button(page, 'Actions for folder Science').click()
  await page.getByRole('menuitem', { name: 'Edit…' }).click()
  const dialog = page.getByRole('dialog', { name: 'Edit folder' })
  const toggle = async (...names: string[]) => {
    await feedsOf(dialog).click()
    for (const name of names) await page.getByRole('option', { name }).click()
    await page.keyboard.press('Escape')
  }
  await toggle('Journal', 'News')
  library.failing = 'POST folders/5/feeds'
  await button(page, 'Save').click()
  await expect(dialog.getByRole('alert').filter({ hasText: 'fft couldn’t do that' })).toBeVisible()
  library.failing = ''
  await toggle('News')
  await button(page, 'Save').click()
  await expect(dialog).toHaveCount(0)
  expect(library.feeds.map(feed => feed.folder_id)).toEqual([null, null])
  expect(library.requests).toEqual([
    ['POST folders/5/feeds', { add: [2], remove: [1] }],
    ['POST folders/5/feeds', { add: [], remove: [1] }],
  ])
})

test('editing a folder keeps changes made elsewhere in the meantime', async ({ page }) => {
  const library = await open(page, [feed(1, 'Journal', 5), feed(2, 'News'), feed(3, 'Other')],
    [{ id: 5, name: 'Science', unread: 0 }, { id: 6, name: 'Daily', unread: 0 }])
  library.retry = 100
  await page.reload()
  await openFeeds(page)
  await button(page, 'Actions for folder Science').click()
  await page.getByRole('menuitem', { name: 'Edit…' }).click()
  const dialog = page.getByRole('dialog', { name: 'Edit folder' })
  await expect(dialog.getByRole('textbox', { name: 'Name' })).toHaveValue('Science')
  // The folder gets another name, its old one goes to another folder, and its feeds change.
  library.folders = [{ id: 5, name: 'Research', unread: 0 }, { id: 6, name: 'Science', unread: 0 }]
  library.feeds = [feed(1, 'Journal', 6), feed(2, 'News'), feed(3, 'Other', 5)]
  await feedsOf(dialog).click()
  await expect(page.getByRole('option', { name: 'Journal (in Science)' })).toBeVisible()
  await page.getByRole('option', { name: 'Journal' }).click()
  await page.getByRole('option', { name: 'News' }).click()
  await page.keyboard.press('Escape')
  await button(page, 'Save').click()
  await expect(dialog).toHaveCount(0)
  expect(library.requests).toEqual([['POST folders/5/feeds', { add: [2], remove: [1] }]])
  expect(library.feeds.map(feed => feed.folder_id)).toEqual([6, 5, 5])
})

test('the first run can start with an empty folder', async ({ page }) => {
  const library = await open(page, [], [])
  await button(page, 'New folder').click()
  const dialog = page.getByRole('dialog', { name: 'New folder' })
  await dialog.getByRole('textbox', { name: 'Name' }).fill('Daily')
  await expect(feedsOf(dialog)).toHaveCount(0)
  await button(page, 'Create folder').click()
  await expect(dialog).toHaveCount(0)
  await expect(button(page, 'New folder')).toBeFocused()
  expect(library.requests).toEqual([['POST folders', { name: 'Daily' }]])
  await openFeeds(page)
  await expect(page.getByRole('link', { name: /^Daily/ })).toBeVisible()
  await expect(button(page, 'Actions for folder Daily')).toBeVisible()
})

test('renames a folder and changes its feeds by keyboard', async ({ page }) => {
  const library = await open(page, [feed(1, 'Journal', 5), feed(2, 'News', 5), feed(3, 'Other')], [{ id: 5, name: 'Science', unread: 0 }])
  await openFeeds(page)
  await button(page, 'Actions for folder Science').focus()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('menuitem', { name: 'Edit…' })).toBeFocused()
  await page.keyboard.press('Enter')
  const dialog = page.getByRole('dialog', { name: 'Edit folder' })
  await expect(dialog.getByRole('textbox', { name: 'Name' })).toBeFocused()
  await page.keyboard.press('ControlOrMeta+a')
  await page.keyboard.type('Research')
  await page.keyboard.press('Tab')
  await expect(feedsOf(dialog)).toBeFocused()
  await page.keyboard.press('Enter')
  const search = page.getByPlaceholder('Search feeds')
  await expect(search).toBeFocused()
  for (const name of ['Journal', 'Other']) {
    await search.fill(name)
    await expect(page.getByRole('option')).toHaveCount(1)
    await page.keyboard.press('ArrowDown')
    await page.keyboard.press('Enter')
  }
  await page.keyboard.press('Escape')
  await expect(search).toBeHidden()
  await button(page, 'Save').press('Enter')
  await expect(dialog).toHaveCount(0)
  await expect(button(page, 'Actions for folder Research')).toBeFocused()
  expect(library.requests).toEqual([
    ['PUT folders/5', { name: 'Research' }],
    ['POST folders/5/feeds', { add: [3], remove: [1] }],
  ])
})

test('deleting an open folder keeps its feeds and returns to all feeds', async ({ page }) => {
  const library = await open(page, [feed(1, 'Journal', 5)], [{ id: 5, name: 'Science', unread: 0 }], '/#folder-5/all')
  await openFeeds(page)
  await button(page, 'Actions for folder Science').click()
  await page.getByRole('menuitem', { name: 'Delete…' }).click()
  const dialog = page.getByRole('alertdialog', { name: 'Delete Science?' })
  await expect(dialog).toContainText('Its feeds and their articles stay.')
  await button(page, 'Cancel').click()
  expect(library.requests).toEqual([])
  await openFeeds(page)
  await button(page, 'Actions for folder Science').click()
  await page.getByRole('menuitem', { name: 'Delete…' }).click()
  await button(page, 'Delete').click()
  await expect(dialog).toHaveCount(0)
  await expect(page).toHaveURL(/#library\/unread$/)
  await openFeeds(page)
  await expect(page.getByRole('link', { name: /^Journal/ })).toBeVisible()
  await expect(page.getByRole('link', { name: /^Science/ })).toHaveCount(0)
})

test('the first run imports a file and reports every feed', async ({ page }) => {
  const library = await open(page, [], [])
  await button(page, 'Import feeds').click()
  const dialog = page.getByRole('dialog', { name: 'Import and export' })
  // There is nothing to export yet.
  await expect(dialog.getByRole('link', { name: 'Export' })).toHaveCount(0)
  await expect(button(page, 'Import')).toBeDisabled()
  const choose = (buffer: string) => dialog.locator('input[type=file]')
    .setInputFiles({ name: 'feeds.opml', mimeType: '', buffer: Buffer.from(buffer) })
  await choose('broken')
  await button(page, 'Import').click()
  await expect(dialog.getByRole('alert').filter({ hasText: 'invalid OPML at line 3' })).toBeVisible()
  library.report = { added: ['https://journal.test/feed', 'https://news.test/feed'], skipped: ['https://old.test/'],
    invalid: [{ outline: 4, line: 7, title: 'Lost', reason: 'missing xmlUrl' }, { outline: null, line: 2, title: null, reason: 'unknown source' }] }
  library.feeds = [feed(1, 'Journal'), feed(2, 'News')]
  await choose('<opml/>')
  await button(page, 'Import').click()
  await expect(dialog.getByText('2 feeds added. 1 skipped, as you already follow it. 2 couldn’t be imported.').first()).toBeVisible()
  await expect(button(page, 'Done')).toBeFocused()
  await expect(dialog.getByText('missing xmlUrl · line 7 · outline 4')).toBeVisible()
  await expect(dialog.getByText('unknown source · line 2', { exact: true })).toBeVisible()
  await dialog.getByRole('button', { name: 'Added (2)' }).click()
  await expect(dialog.getByText('https://news.test/feed')).toBeVisible()
  await dialog.getByRole('button', { name: 'Skipped (1)' }).click()
  await expect(dialog.getByText('https://old.test/')).toBeVisible()
  await button(page, 'Done').click()
  await expect(dialog).toHaveCount(0)
  await openFeeds(page)
  await expect(page.getByRole('link', { name: /^News/ })).toBeVisible()
  expect(library.requests).toEqual([['POST opml', 'broken'], ['POST opml', '<opml/>']])
})

test('exports a file, and says what is special about plugin feeds', async ({ page }) => {
  const library = await open(page, [feed(1, 'Journal')], [])
  await more(page, 'Import and export…')
  const dialog = page.getByRole('dialog', { name: 'Import and export' })
  const download = page.waitForEvent('download')
  await settle(page)
  await dialog.getByRole('link', { name: 'Export' }).click()
  expect((await download).suggestedFilename()).toBe('food-for-thought.opml')
  await expect(dialog.getByText('only fft can import them')).toHaveCount(0)
  library.feeds = [feed(1, 'Journal'), feed(2, 'Notices', null, 'plugin:notices')]
  await page.reload()
  await more(page, 'Import and export…')
  await expect(dialog.getByText('only fft can import them')).toBeVisible()
})

test('signing out removes the library from the page, and only once it worked', async ({ page }) => {
  await serve(page, { hasPassword: true })
  await page.goto('/#feed-1/unread')
  await page.goto('/#library/unread')
  await expect(page.getByText('Story 120')).toBeVisible()
  await openFeeds(page)
  let status = 500
  await page.route('**/api/logout', route => status === 204 ? route.fallback() : route.fulfill({ status }))
  await button(page, 'Sign out').click()
  await expect(page.getByRole('alert').filter({ hasText: 'Couldn’t sign out. Try again.' })).toBeVisible()
  await expect(page.getByLabel('Password')).toHaveCount(0)
  status = 204
  await button(page, 'Sign out').click()
  await expect(page.getByLabel('Password')).toBeVisible()
  await expect(page).toHaveTitle('Sign in · Food for Thought')
  await expect(page.getByText(/Story|Feed 1/)).toHaveCount(0)
  // Neither Back nor a reload shows it again.
  await page.goBack()
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  await expect(page.getByLabel('Password')).toBeVisible()
  await page.reload()
  await expect(page.getByLabel('Password')).toBeVisible()
})

test('signing out waits for changes that are being saved, but not for long', async ({ page }) => {
  const { entries } = await serve(page, { hasPassword: true })
  const requests: string[] = []
  page.on('request', request => {
    if (/state|logout/.test(request.url())) requests.push(new URL(request.url()).pathname.slice(5))
  })
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/api/entries/state', async route => { await gate; await route.fallback() })
  await page.goto('/#library/all')
  await expect(page.getByText('Story 120')).toBeVisible()
  const star = async () => { for (const key of ['n', 's', 'n', 's']) await page.keyboard.press(key) }
  await star()
  await openFeeds(page)
  await button(page, 'Sign out').click()
  await expect(button(page, 'Sign out')).toHaveAttribute('aria-busy', 'true')
  expect(requests).toEqual(['entries/state'])
  release()
  await expect(page.getByLabel('Password')).toBeVisible()
  expect(requests).toEqual(['entries/state', 'entries/state', 'logout'])
  expect(entries.slice(0, 2).every(entry => entry.starred)).toBe(true)

  // A save that never ends can't keep the user signed in.
  await serve(page, { hasPassword: true })
  await page.route('**/api/entries/state', () => {})
  await page.reload()
  await expect(page.getByText('Story 120')).toBeVisible()
  await star()
  await openFeeds(page)
  await button(page, 'Sign out').click()
  await expect(page.getByLabel('Password')).toBeVisible({ timeout: 10_000 })
})

test('there is no sign-out without a password', async ({ page }) => {
  await serve(page)
  await page.goto('/')
  await openFeeds(page)
  await expect(button(page, 'Settings')).toBeVisible()
  await expect(button(page, 'Sign out')).toHaveCount(0)
})

for (const isSuspended of [false, true]) {
  test(`signing out also closes the library in ${isSuspended ? 'a suspended' : 'another'} tab without a connection`, async ({ page, context }) => {
    await serve(page, { hasPassword: true })
    const other = await context.newPage()
    // A suspended tab misses the event.
    if (isSuspended) await other.addInitScript(() => addEventListener('storage', event => event.stopImmediatePropagation()))
    await serve(other, { hasPassword: true })
    for (const tab of [page, other]) {
      await tab.goto('/')
      await expect(tab.getByText('Story 120')).toBeVisible()
    }
    const show = (state: string) => other.evaluate(state => {
      Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state })
      document.dispatchEvent(new Event('visibilitychange'))
    }, state)
    await show('hidden')
    await other.route('**', route => route.abort())

    await openFeeds(page)
    await button(page, 'Sign out').click()
    await expect(page.getByLabel('Password')).toBeVisible()
    if (isSuspended) {
      await expect(other.getByText('Story 120')).toBeVisible()
      await show('visible')
    }
    await expect(other.getByLabel('Password')).toBeVisible()
    await expect(other.getByText(/Story|Feed 1/)).toHaveCount(0)

    // It doesn't affect the next session.
    await serve(page, { hasPassword: true })
    await page.reload()
    await expect(page.getByText('Story 120')).toBeVisible()
  })
}
