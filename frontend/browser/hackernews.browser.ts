import { execFile, spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { mkdir, mkdtemp, readFile, readlink, rm, symlink, unlink, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import type { AddressInfo } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { promisify } from 'node:util'
import { expect, test as base, type Page } from '@playwright/test'
import type { EntryPage } from '../src/api.generated'
import { add, button, choose, controls, list, row } from './fields'
import { closeFeeds, openFeedPlugins, openFeeds, openInstaller, openPluginSettings, settle } from './layout'

const run = promisify(execFile)

const feed = 'Hacker News (sample front page)'
const example = '../examples/plugins/hackernews.lua'
const updatedDescription = 'Count votes and comments in HN RSS descriptions.'

type Library = {
  origin: string
  feedUrl: string
  pluginUrl: string
  file: string
  downloads: number
  publishUpdate: () => void
  publishArrival: () => Promise<void>
  refresh: () => Promise<void>
  removeTransform: () => Promise<void>
  replaceCode: () => Promise<void>
}

// Ask Cargo for the executable so this also works with a custom target directory.
async function buildFft(): Promise<string> {
  const { stdout } = await run('cargo', ['build', '--locked', '--bin', 'fft', '--message-format=json'],
    { maxBuffer: 8 * 1024 * 1024 })
  const artifacts = stdout.trim().split('\n').map(line => JSON.parse(line))
  return artifacts.find(item => item.target?.name === 'fft' && item.executable).executable
}

const test = base.extend<{ library: Library, seed: 'cli' | 'empty' | 'linked' }>({
  seed: 'cli',
  library: [async ({ context, baseURL, seed }, provide) => {
    const fft = await buildFft()
    let plugin = await readFile(example, 'utf8')
    const home = await mkdtemp(join(tmpdir(), 'fft-hackernews-'))
    const env = { ...process.env, FFT_CONFIG_DIR: join(home, 'config'), FFT_DATA_DIR: join(home, 'data') }
    const cli = (...args: string[]) => run(fft, args, { env })
    const directory = join(env.FFT_CONFIG_DIR, 'plugins')
    const file = join(directory, 'hackernews.lua')
    let downloads = 0
    let rss: string
    const site = createServer((request, response) => {
      if (request.url === '/hackernews.lua') {
        downloads++
        return response.writeHead(200, { 'Content-Type': 'text/plain' }).end(plugin)
      }
      if (request.url !== '/feed.xml') return response.writeHead(404).end()
      response.writeHead(200, { 'Content-Type': 'application/rss+xml' }).end(rss)
    })
    let server: ChildProcess | undefined
    try {
      site.listen(0, '127.0.0.1')
      await once(site, 'listening')
      const host = 'http://127.0.0.1:' + (site.address() as AddressInfo).port
      const feedUrl = host + '/feed.xml'
      async function publish(file: string) {
        // Keep the server's site icon check on loopback too.
        const xml = await readFile('../examples/hackernews/' + file, 'utf8')
        rss = xml.replace('<link>https://news.example.org/</link>', `<link>${host}/</link>`)
        expect(rss).toContain(`<link>${host}/</link>`)
      }
      const publishArrival = () => publish('later-with-arrival.xml')
      async function refresh(added: number) {
        const result = await cli('refresh', '1', '--json')
        expect(JSON.parse(result.stdout)).toMatchObject([{ added, error: null }])
      }

      await publish('frontpage.xml')
      await mkdir(directory, { recursive: true })
      if (seed === 'cli') {
        await cli('plugin', 'install', example, '--yes')
        // Import without a scheduler so the per-feed transform runs on the first fetch.
        const opml = join(home, 'feed.opml')
        await writeFile(opml, `<opml version="2.0"><body><outline type="rss" xmlUrl="${feedUrl}"/></body></opml>`)
        await cli('import', opml)
        await cli('transforms', '1', '--set', '[{"name":"hackernews"}]')
        await refresh(60)
      } else if (seed === 'linked') {
        const target = join(home, 'store.lua')
        await writeFile(target, plugin, { mode: 0o444 })
        await symlink(target, file)
      }

      server = spawn(fft, ['serve', '--port', '0'], { env })
      const logs = createInterface({ input: server.stderr! })
      const [line] = await once(logs, 'line', { signal: AbortSignal.timeout(10_000) })
      const { address } = JSON.parse(line).fields
      expect(address).toMatch(/^127\.0\.0\.1:\d+$/)
      const origin = 'http://' + address
      // Keep the debug server's origin and API. Let Chromium's connection pool
      // load Vite's modules instead of opening a connection per intercepted request.
      await context.route(url => url.origin === origin && !url.pathname.startsWith('/api/'), route => {
        const url = new URL(route.request().url())
        return route.continue({ url: baseURL + url.pathname + url.search })
      })
      await provide({
        origin,
        feedUrl,
        pluginUrl: host + '/hackernews.lua',
        file,
        get downloads() { return downloads },
        publishUpdate: () => {
          plugin = plugin.replace('Add points and comment counts to Hacker News articles.', updatedDescription)
        },
        publishArrival,
        replaceCode: async () => {
          const code = await readFile(file, 'utf8')
          await writeFile(file, code.replace('fields.points = points', 'fields.points = points + 100'))
        },
        refresh: async () => {
          await publishArrival()
          await refresh(1)
        },
        removeTransform: async () => { await cli('transforms', '1', '--set', '[]') },
      })
    } finally {
      if (server?.kill()) await once(server, 'exit')
      site.close()
      await rm(home, { recursive: true, force: true })
    }
  }, { timeout: 600_000 }],
})

// Each server starts plugin workers with wall-clock limits. Run one library
// at a time so these tests don't compete with each other for CPU.
test.describe.configure({ mode: 'default' })

async function rank(page: Page) {
  await add(page, 'Points', '100')
  await add(page, 'Comments', '20')
  await controls(page).click()
  await choose(page, 'Sort by', 'Comments')
  await expect(row(page, 0)).toHaveAccessibleName(/A mill powered by tides.*Comments 135 Points 310/)
}

test('Hacker News from RSS through the reader to a filtered bulk read', async ({ page, context, request, library }) => {
  const entries = async (query: string): Promise<EntryPage> =>
    (await request.get(library.origin + '/api/entries?feed_id=1&' + query)).json()
  const first = await entries('unread=true')
  const clock = first.entries[0]
  expect(clock.fields).toEqual({ 'hackernews.points': 99, 'hackernews.comments': 27 })
  expect(first.entries).toHaveLength(50)
  const second = await entries('unread=true&before=' + first.next_before)
  const mill = second.entries.at(-1)!
  expect(mill.title).toBe('A mill powered by tides')

  await page.setViewportSize({ width: 1680, height: 900 })
  await page.goto(library.origin + '/#feed-1/unread')
  await button(page, 'Columns').click()
  for (const name of ['Points', 'Comments']) await page.getByRole('checkbox', { name }).check()
  await button(page, 'Close').click()
  await expect(list(page).getByRole('group', { name: 'Article columns' })).toBeVisible()
  await expect(row(page, 0)).toHaveAccessibleName(/test a clock.*Comments 27 Points 99/)
  await row(page, 0).press('s')
  await expect(row(page, 0)).toHaveAccessibleName(/^Starred .*clock.*Unread/)

  await rank(page)
  await expect(row(page, 0)).toHaveAttribute('href', new RegExp('/' + mill.id + '$'))
  await expect(button(page, 'Comments, sorted descending. Sort ascending')).toBeVisible()

  await page.setViewportSize({ width: 390, height: 844 })
  await expect(list(page).getByRole('group', { name: 'Article columns' })).toHaveCount(0)
  for (const text of ['Comments', '135', 'Points', '310']) {
    await expect(row(page, 0).getByText(text, { exact: true })).toBeInViewport({ ratio: 1 })
  }
  await list(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  const planetarium = row(page, 51)
  await expect(planetarium).toHaveAccessibleName(/A pocket planetarium.*Comments 20 Points 100/)
  await expect(list(page).locator('[aria-posinset="52"]')).toHaveAttribute('aria-setsize', '52')
  const view = page.url()
  await planetarium.click()
  await expect(page.getByRole('article')).toContainText('# Comments: 20')
  await page.goBack()
  await expect(page).toHaveURL(view)
  await expect(planetarium).toBeFocused()
  await expect(planetarium).toHaveAccessibleName(/A pocket planetarium Read/)
  await settle(page)
  await expect(planetarium).toBeInViewport()
  const top = () => planetarium.evaluate(el => el.getBoundingClientRect().top)
  const before = await top()
  await library.refresh()
  const arrivals = button(page, 'Show new entries')
  await expect(arrivals).toBeVisible()
  await expect(planetarium).toBeFocused()
  await expect(planetarium).toHaveAccessibleName(/A pocket planetarium Read/)
  expect(await top()).toBe(before)

  // Open the same unread view afresh without accepting arrivals in the original tab.
  const fresh = await context.newPage()
  await fresh.goto(view)
  await expect(row(fresh, 0)).toHaveAccessibleName(/^Starred .*clock.*Unread.*Comments 150 Points 186/)
  await expect(row(fresh, 0)).toHaveAttribute('href', new RegExp('/' + clock.id + '$'))
  await expect(row(fresh, 1)).toHaveAccessibleName(/A mechanical tide gauge.*Comments 140 Points 125/)
  await expect(row(fresh, 2)).toHaveAccessibleName(/A mill powered by tides/)
  await list(fresh).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
  await expect(list(fresh).locator('[aria-posinset="53"]')).toHaveAttribute('aria-setsize', '53')
  await expect(list(fresh).getByText('A pocket planetarium')).toHaveCount(0)
  await fresh.close()

  const marked = page.waitForResponse('**/api/entries/mark-read')
  await button(page, 'Mark all read').click()
  const result = await marked
  expect(result.request().postDataJSON()).toEqual({
    feed_id: 1, snapshot: first.snapshot, predicates: [
      { key: 'hackernews.points', test: { at_least: 100 } },
      { key: 'hackernews.comments', test: { at_least: 20 } },
    ],
  })
  // 52 initial matches, less the opened story, plus the clock that now qualifies.
  expect(await result.json()).toEqual({ updated: 52 })
  const unread = await entries('unread=true')
  expect(unread.entries.map(entry => entry.title)).toEqual([
    'A mechanical tide gauge', 'Tracing one packet', 'A house made of sand', 'Walking the night train route',
    'Counting without numbers', 'A postcard from orbit', 'Measuring a coastline', 'A tiny compiler',
  ])
  await arrivals.click()
  await expect(row(page, 0)).toHaveAccessibleName(/A mechanical tide gauge Unread/)
  await expect(list(page).getByRole('link')).toHaveCount(1)

  // The RSS descriptions remain, but only the assigned transform supplies the columns.
  await page.close()
  await library.removeTransform()
  const plain = await entries('limit=100')
  expect(plain.entries).toHaveLength(61)
  expect(plain.field_definitions).toEqual({})
  expect(plain.entries.filter(entry => entry.fields)).toEqual([])
})

test('feed plugins guard against a second editor and an intervening CLI save even without events', async ({ page, context, library, request }) => {
  const url = library.origin + '/#feed-1/unread'
  const other = await context.newPage()
  await page.route('**/api/events', route => route.fulfill({
    contentType: 'text/event-stream', body: 'retry: 600000\n\n',
  }))
  await Promise.all([page, other].map(async tab => {
    await tab.goto(url)
    await openFeedPlugins(tab, feed)
    await button(tab, 'Add again').click()
  }))
  const writes: string[] = []
  page.on('request', request => {
    if (request.method() === 'PUT') writes.push(request.headers()['x-transform-revision'])
  })
  // Save three uses, then try to overwrite them with the stale two-use draft.
  await button(other, 'Add again').first().click()
  await button(other, 'Save').click()
  await expect(other.getByText('Plugins saved')).toBeVisible()
  await button(page, 'Save').click()
  await button(page, 'Reload and compare').click()
  await expect(button(page, 'Replace saved list')).toBeEnabled()
  expect(writes).toHaveLength(1)
  const saved = await request.get(library.origin + '/api/feeds/1/transforms')
  expect(await saved.json()).toMatchObject(Array(3).fill({ name: 'hackernews' }))
  await button(other, 'Add again').first().click()
  await library.removeTransform()
  // One tab hears the CLI edit, keeps its draft and refreshes the underlying catalog.
  await expect(button(other, 'Reload and compare')).toBeVisible()
  await expect(button(other, 'Remove')).toHaveCount(4)
  await expect(button(other, 'Columns')).toHaveCount(0)
  // The other tab misses that edit too. The compared revision must still be checked.
  await button(page, 'Replace saved list').click()
  await button(page, 'Reload and compare').click()
  await expect(page.getByText('No plugins in the saved list.')).toBeVisible()
  await expect(button(page, 'Remove')).toHaveCount(2)
  expect(writes).toHaveLength(2)
  await button(page, 'Replace saved list').click()
  await expect(page.getByText('Plugins saved')).toBeVisible()
  expect(new Set(writes).size).toBe(3)
  // Wait for the other tab to receive the replacement. A live refresh in
  // the middle of the comparison can invalidate it and require another.
  await expect(button(other, 'Columns')).toBeVisible()
  await button(other, 'Reload and compare').click()
  await button(other, 'Discard my edits').click()
  await expect(button(other, 'Remove')).toHaveCount(2)
  await button(other, 'Done').click()
  await expect(button(other, 'Columns')).toBeVisible()
})

test('installing topics over an unsaved feed list requires comparison and keeps both uses', async ({ page, library, request }) => {
  await page.goto(library.origin + '/#feed-1/unread')
  await openFeedPlugins(page, feed)
  await button(page, 'Add again').click()
  await button(page, 'Install a plugin…').click()
  await page.locator('input[type=file]').setInputFiles('../examples/plugins/topics.lua')
  await button(page, 'Review').click()
  await button(page, 'Install').click()
  await page.getByRole('dialog', { name: 'Plugin installed' }).getByRole('button', { name: 'Done' }).click()
  await button(page, 'Reload and compare').click()
  await expect(page.getByRole('heading', { name: 'Saved list' })).toBeVisible()
  await expect(button(page, 'Remove')).toHaveCount(2)
  await page.getByRole('region', { name: 'topics', exact: true }).getByRole('button', { name: 'Turn on' }).click()
  await page.getByLabel('tag', { exact: true }).fill('travel')
  await page.getByLabel('words', { exact: true }).fill('ferry, train')
  await button(page, 'Replace saved list').click()
  await expect(page.getByText('Plugins saved')).toBeVisible()
  const stored = await request.get(library.origin + '/api/feeds/1/transforms')
  expect(await stored.json()).toMatchObject([
    { name: 'hackernews' }, { name: 'hackernews' }, { name: 'topics', config: { tag: 'travel', words: 'ferry, train' } },
  ])
})

test('replacing code with the same field declarations stops after the first saved page', async ({ page, library, request }) => {
  await library.removeTransform()
  // A manual edit sends no event. The apply token must catch it on its own.
  await page.route('**/api/events', route => route.fulfill({ contentType: 'text/event-stream', body: 'retry: 600000\n\n' }))
  const requests: { apply?: boolean, before?: number, token?: string }[] = []
  await page.route('**/api/feeds/1/extract-fields', async route => {
    requests.push(route.request().postDataJSON())
    if (requests.length === 3) await library.replaceCode()
    await route.continue()
  })
  await page.goto(library.origin + '/#feed-1/all')
  await openFeedPlugins(page, feed)
  await turnOn(page)
  await button(page, 'Preview values…').click()
  const dialog = page.getByRole('dialog', { name: 'Fill in values' })
  await expect(dialog).toContainText('Points · 99')
  await button(page, 'Fill in values').click()
  await expect(dialog).toContainText('The plugin file or its fields changed.')
  await expect(dialog).toContainText('5 updated')
  await expect(button(page, 'Retry page')).toHaveCount(0)
  await expect(button(page, 'Fill in values')).toHaveCount(0)
  expect(requests).toHaveLength(3)
  expect(requests[1].token).toBeTruthy()
  expect(requests[2].token).toBe(requests[1].token)
  const stored: EntryPage = await (await request.get(library.origin + '/api/entries?feed_id=1&limit=100')).json()
  expect(stored.entries.filter(entry => entry.fields)).toHaveLength(5)
  expect(stored.entries[0].fields?.['hackernews.points']).toBe(99)
  await page.keyboard.press('Escape')
  await button(page, 'Preview values…').click()
  await expect(dialog).toContainText('Points · 199')
  expect(requests).toHaveLength(4)
  expect(requests[3]).toEqual({ plugin: 'hackernews' })
})

test('filling stored articles updates a scrolled ranking in place through live events', async ({ page, library, context }) => {
  await library.removeTransform()
  const url = library.origin + '/#feed-1/all'
  await page.goto(url)
  await openFeedPlugins(page, feed)
  await turnOn(page)
  await button(page, 'Preview values…').click()
  await expect(button(page, 'Fill in values')).toBeEnabled()

  const other = await context.newPage()
  await other.setViewportSize({ width: 1680, height: 900 })
  await other.goto(url)
  await button(other, 'Columns').click()
  await other.getByRole('checkbox', { name: 'Points' }).check()
  await other.keyboard.press('Escape')
  await button(other, 'Points. Sort descending').click()
  await expect(button(other, 'Points, sorted descending. Sort ascending')).toBeVisible()
  await list(other).evaluate(el => el.parentElement!.scrollTop = 1100)
  await settle(other)
  const article = row(other, 16)
  await expect(article).toHaveAccessibleName(/Points Missing/)
  const href = await article.getAttribute('href')
  const top = () => article.evaluate(el => el.getBoundingClientRect().top)
  const before = await top()
  await button(page, 'Fill in values').click()
  const dialog = page.getByRole('dialog', { name: 'Fill in values' })
  await expect(dialog).toContainText('58 updated · 0 unchanged · 0 failed', { timeout: 20000 })
  await expect(dialog).toContainText('No values found for 2 articles')
  await expect(article).toHaveAccessibleName(/Points [0-9]/)
  await expect(article).toHaveAttribute('href', href!)
  expect(await top()).toBe(before)
  await page.keyboard.press('Escape')
  await button(page, 'Preview values…').click()
  await button(page, 'Fill in values').click()
  await expect(dialog).toContainText('0 updated · 58 unchanged · 0 failed', { timeout: 20000 })
})

const installed = (page: Page) => page.getByRole('dialog', { name: 'Plugin installed' })
const manager = (page: Page) => page.getByRole('dialog', { name: 'Manage plugins' })

async function subscribe(page: Page, library: Library) {
  await page.goto(library.origin)
  await page.getByLabel('Website or feed address').fill(library.feedUrl)
  await button(page, 'Find feed').click()
  await expect(page).toHaveURL(/#feed-1\/unread$/)
  await expect(row(page, 0)).toHaveAccessibleName(/test a clock.*Unread/)
  await expect(button(page, 'Columns')).toHaveCount(0)
}

async function turnOn(page: Page) {
  await button(page, 'Turn on').click()
  await button(page, 'Save').click()
  await expect(page.getByText('Plugins saved')).toBeVisible()
}

async function checkUpdate(page: Page, library: Library) {
  await expect(manager(page)).toContainText(library.pluginUrl)
  await button(page, 'Check for update').click()
  const check = page.getByRole('dialog', { name: 'Check for update' })
  await expect(check).toBeVisible()
  expect(library.downloads).toBe(1)
  const original = await readFile(example, 'utf8')
  expect(await readFile(library.file, 'utf8')).toBe(original)
  await check.getByRole('button', { name: 'Check for update' }).click()
  const review = page.getByRole('dialog', { name: 'Review update' })
  await expect(review).toContainText(updatedDescription)
  await expect(review).toContainText('Previous description · Add points and comment counts')
  expect(library.downloads).toBe(2)
  expect(await readFile(library.file, 'utf8')).toBe(original)
  await button(page, 'Update').click()
  await installed(page).getByRole('button', { name: 'Done' }).click()
  await expect(manager(page)).toContainText(updatedDescription)
  expect(await readFile(library.file, 'utf8')).toContain(updatedDescription)
  expect(library.downloads).toBe(2)
}

for (const source of ['file', 'URL'] as const) {
  test.describe(source === 'file' ? 'Desktop setup from a file' : 'Phone setup from a URL', () => {
    test.use({ seed: 'empty' })
    if (source === 'URL') test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })

    test('rank plain Hacker News stories, refresh and remove the plugin', async ({ page, library, request }) => {
      test.slow()
      // All library changes go through the UI. Read all rows to check even the unrendered ones.
      const entries = async (): Promise<EntryPage> =>
        (await request.get(library.origin + '/api/entries?feed_id=1&limit=100')).json()
      await subscribe(page, library)
      const plain = await entries()
      expect(plain.entries).toHaveLength(60)
      expect(plain.field_definitions).toEqual({})
      expect(plain.entries.filter(entry => entry.fields)).toEqual([])

      await openFeedPlugins(page, feed)
      await button(page, 'Install a plugin…').click()
      if (source === 'file') await page.locator('input[type=file]').setInputFiles(example)
      else await page.getByLabel('Plugin address').fill(library.pluginUrl)
      await button(page, 'Review').click()
      const review = page.getByRole('dialog', { name: 'Review plugin' })
      await expect(review).toContainText('This plugin cannot make network requests.')
      await expect(review).toContainText('No current uses.')
      await button(page, 'Install').click()
      await installed(page).getByRole('button', { name: 'Done' }).click()
      expect(library.downloads).toBe(source === 'file' ? 0 : 1)
      if (source === 'URL') library.publishUpdate()
      await turnOn(page)
      await button(page, 'Preview values…').click()
      const values = page.getByRole('dialog', { name: 'Fill in values' })
      await expect(values).toContainText('Points · 99')
      await expect(values).toContainText('Comments · 27')
      expect((await entries()).entries).toEqual(plain.entries)
      await button(page, 'Fill in values').click()
      await expect(values).toContainText('Finished · 60 articles checked', { timeout: 20000 })
      await expect(values).toContainText('58 updated · 0 unchanged · 0 failed')
      await expect(values).toContainText('No values found for 2 articles')
      const filled = await entries()
      const counts = filled.entries.map(({ fields }) =>
        [fields?.['hackernews.points'], fields?.['hackernews.comments']].filter(Number.isFinite).length)
      expect(counts.filter(n => n > 0)).toHaveLength(58)
      expect(counts.filter(n => n === 2)).toHaveLength(55)
      expect(counts.filter(n => n === 1)).toHaveLength(3)
      expect(counts.filter(n => n === 0)).toHaveLength(2)

      await button(page, 'Choose columns…').click()
      for (const name of ['Points', 'Comments']) await page.getByRole('checkbox', { name }).check()
      await page.getByRole('dialog', { name: 'Article columns' }).getByRole('button', { name: 'Close' }).click()
      await values.getByRole('button', { name: 'Done' }).click()
      await button(page, 'Done').click()
      await closeFeeds(page)
      await expect(row(page, 0)).toHaveAccessibleName(/test a clock.*Comments 27 Points 99/)
      await rank(page)
      await list(page).evaluate(el => el.parentElement!.scrollTop = el.scrollHeight)
      await expect(row(page, 51)).toHaveAccessibleName(/A pocket planetarium.*Comments 20 Points 100/)
      await expect(list(page).locator('[aria-posinset="52"]')).toHaveAttribute('aria-setsize', '52')
      await row(page, 51).click()
      await button(page, 'Star').click()
      await expect(button(page, 'Unstar')).toBeVisible()
      await page.goBack()

      await library.publishArrival()
      await openFeeds(page)
      await button(page, 'Actions for ' + feed).click()
      await page.getByRole('menuitem', { name: 'Refresh', exact: true }).click()
      await closeFeeds(page)
      await button(page, 'Show new entries').click()
      await expect(row(page, 0)).toHaveAccessibleName(/test a clock.*Comments 150 Points 186/)
      await expect(row(page, 1)).toHaveAccessibleName(/A mechanical tide gauge.*Comments 140 Points 125/)
      const refreshed = await entries()
      expect(refreshed.entries).toHaveLength(61)
      expect(refreshed.entries[1].id).toBe(plain.entries[0].id)
      expect(refreshed.entries).toContainEqual(expect.objectContaining({
        title: 'A pocket planetarium', read: true, starred: true,
      }))

      await openFeedPlugins(page, feed)
      await button(page, 'Remove').click()
      await button(page, 'Save').click()
      await button(page, 'Turn off and save').click()
      await expect(page.getByText('Plugins saved')).toBeVisible()
      await button(page, 'Done').click()
      await closeFeeds(page)
      await button(page, 'Reset sort and filters').click()
      await expect(row(page, 0)).toHaveAccessibleName(/A mechanical tide gauge/)
      await expect(row(page, 0)).not.toHaveAccessibleName(/Comments|Points/)
      await expect(button(page, 'Columns')).toHaveCount(0)
      const off = await entries()
      expect(off.field_definitions).toEqual({})
      expect(off.entries).toEqual(refreshed.entries.map(entry => {
        const copy = { ...entry }
        delete copy.fields
        return copy
      }))

      await openPluginSettings(page)
      if (source === 'URL') await checkUpdate(page, library)
      await button(page, 'Remove…').click()
      await page.getByRole('alertdialog').getByRole('button', { name: 'Remove' }).click()
      await expect(manager(page)).toContainText('hackernews removed.')
      await expect(manager(page)).toContainText('No plugins installed')
      await expect(readFile(library.file)).rejects.toMatchObject({ code: 'ENOENT' })
    })
  })
}

test('restoring a missing file identifies the assigned feed before and after installation', async ({ page, library }) => {
  await unlink(library.file)
  await page.goto(library.origin)
  await openInstaller(page)
  await page.locator('input[type=file]').setInputFiles(example)
  await button(page, 'Review').click()
  const review = page.getByRole('dialog', { name: 'Review plugin' })
  await expect(review).toContainText('The plugin file is missing.')
  async function expectUse(dialog: typeof review) {
    await expect(dialog).toContainText('Already in use')
    await expect(dialog).toContainText('Feed · ' + feed)
    await expect(dialog).toContainText('On the next refresh, it can process new articles and those the publisher changed.')
  }
  await expectUse(review)
  await button(page, 'Install').click()
  await expectUse(installed(page))
  expect(await readFile(library.file, 'utf8')).toBe(await readFile(example, 'utf8'))
})

test.describe('Home Manager', () => {
  test.use({ seed: 'linked' })

  test('a read-only linked plugin can run but cannot be replaced or removed', async ({ page, library }) => {
    const target = await readlink(library.file)
    await subscribe(page, library)
    await openPluginSettings(page)
    await expect(manager(page)).toContainText('No current uses.')
    await expect(manager(page)).toContainText('Can’t update or remove · symbolic link')
    await expect(manager(page).getByRole('button', { name: /Check for update|Remove/ })).toHaveCount(0)
    await manager(page).getByRole('button', { name: 'Install plugin' }).click()
    library.publishUpdate()
    await page.getByLabel('Plugin address').fill(library.pluginUrl)
    await button(page, 'Review').click()
    const review = page.getByRole('dialog', { name: 'Review update' })
    await expect(review).toContainText(updatedDescription)
    await expect(review).toContainText('Managed elsewhere, for example by Home Manager')
    await expect(review.getByRole('button', { name: /Install|Update/ })).toHaveCount(0)
    await page.reload()
    await openFeedPlugins(page, feed)
    await turnOn(page)
    await button(page, 'Preview values…').click()
    await expect(page.getByRole('dialog', { name: 'Fill in values' })).toContainText('Points · 99')
    expect(await readlink(library.file)).toBe(target)
    expect(await readFile(target, 'utf8')).toBe(await readFile(example, 'utf8'))
  })
})
