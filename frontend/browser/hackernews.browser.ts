import { execFile, spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import type { AddressInfo } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { promisify } from 'node:util'
import { expect, test as base } from '@playwright/test'
import type { EntryPage } from '../src/api.generated'
import { add, button, choose, controls, list, row } from './fields'
import { settle } from './layout'

const run = promisify(execFile)

type Library = { origin: string, refresh: () => Promise<void>, removeTransform: () => Promise<void> }

// Only the shard running this test needs the real backend. Ask Cargo for the executable
// so this also works with a custom target directory.
async function buildFft(): Promise<string> {
  const { stdout } = await run('cargo', ['build', '--locked', '--bin', 'fft', '--message-format=json'],
    { maxBuffer: 8 * 1024 * 1024 })
  const artifacts = stdout.trim().split('\n').map(line => JSON.parse(line))
  return artifacts.find(item => item.target?.name === 'fft' && item.executable).executable
}

const test = base.extend<{ library: Library }>({
  library: [async ({ context, baseURL }, provide) => {
    const fft = await buildFft()
    const home = await mkdtemp(join(tmpdir(), 'fft-hackernews-'))
    const env = { ...process.env, FFT_CONFIG_DIR: join(home, 'config'), FFT_DATA_DIR: join(home, 'data') }
    const cli = (...args: string[]) => run(fft, args, { env })
    let rss: string
    const site = createServer((request, response) => {
      if (request.url !== '/feed.xml') return response.writeHead(404).end()
      response.writeHead(200, { 'Content-Type': 'application/rss+xml' }).end(rss)
    })
    let server: ChildProcess | undefined
    try {
      site.listen(0, '127.0.0.1')
      await once(site, 'listening')
      const host = 'http://127.0.0.1:' + (site.address() as AddressInfo).port
      async function refresh(file: string, added: number) {
        // Keep the server's site icon check on loopback too.
        const xml = await readFile('../examples/hackernews/' + file, 'utf8')
        rss = xml.replace('<link>https://news.example.org/</link>', `<link>${host}/</link>`)
        expect(rss).toContain(`<link>${host}/</link>`)
        const result = await cli('refresh', '1', '--json')
        expect(JSON.parse(result.stdout)).toMatchObject([{ added, error: null }])
      }

      const plugins = join(env.FFT_CONFIG_DIR, 'plugins')
      await mkdir(plugins, { recursive: true })
      await copyFile('../examples/hackernews.lua', join(plugins, 'hackernews.lua'))
      // Import without a scheduler so the per-feed transform runs on the first fetch.
      const opml = join(home, 'feed.opml')
      await writeFile(opml, `<opml version="2.0"><body><outline type="rss" xmlUrl="${host}/feed.xml"/></body></opml>`)
      await cli('import', opml)
      await cli('transforms', '1', '--set', '[{"name":"hackernews"}]')
      await refresh('frontpage.xml', 60)

      server = spawn(fft, ['serve', '--port', '0'], { env })
      const logs = createInterface({ input: server.stderr! })
      const [line] = await once(logs, 'line', { signal: AbortSignal.timeout(10_000) })
      const { address } = JSON.parse(line).fields
      expect(address).toMatch(/^127\.0\.0\.1:\d+$/)
      const origin = 'http://' + address
      // The debug server owns the origin and all API traffic. Vite supplies only the frontend.
      await context.route(url => url.origin === origin && !url.pathname.startsWith('/api/'), async route => {
        const url = new URL(route.request().url())
        await route.fulfill({ response: await route.fetch({ url: baseURL + url.pathname + url.search }) })
      })
      await provide({
        origin,
        refresh: () => refresh('later-with-arrival.xml', 1),
        removeTransform: async () => { await cli('transforms', '1', '--set', '[]') },
      })
    } finally {
      if (server?.kill()) await once(server, 'exit')
      site.close()
      await rm(home, { recursive: true, force: true })
    }
  }, { timeout: 600_000 }],
})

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

  await add(page, 'Points', '100')
  await add(page, 'Comments', '20')
  await controls(page).click()
  await choose(page, 'Sort by', 'Comments')
  await expect(row(page, 0)).toHaveAccessibleName(/A mill powered by tides.*Comments 135 Points 310/)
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
